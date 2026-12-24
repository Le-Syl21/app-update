//! What GitHub says of the latest release, and the download.

use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use semver::Version;
use serde_json::Value;

use crate::{App, Download, Error, Release};

fn agent(whole_request: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(concat!("app-update/", env!("CARGO_PKG_VERSION")))
        .timeout_global(whole_request)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .build()
        .new_agent()
}

/// The latest release, as the API describes it. Drafts and pre-releases are
/// never the latest one.
pub(crate) fn latest(api: &str, repo: &str) -> Result<Value, Error> {
    let url = format!("{}/repos/{repo}/releases/latest", api.trim_end_matches('/'));
    let body = agent(Some(Duration::from_secs(30)))
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .call()?
        .into_body()
        .read_to_string()?;
    Ok(serde_json::from_str(&body)?)
}

/// `latest` when it is newer than the running version, and its file for this
/// system when it has one with a checksum.
pub(crate) fn newer(
    app: &App,
    latest: &Value,
) -> Result<Option<(Release, Option<Download>)>, Error> {
    let tag = latest["tag_name"]
        .as_str()
        .ok_or("the release has no tag")?;
    let version = tag.trim_start_matches('v');
    if Version::parse(version)? <= Version::parse(&app.version)? {
        return Ok(None);
    }
    let wanted = app
        .asset
        .replace("{version}", version)
        .replace("{tag}", tag);
    let download = latest["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|asset| asset["name"] == wanted.as_str())
        .and_then(|asset| {
            Some(Download {
                url: asset["browser_download_url"].as_str()?.to_owned(),
                sha256: asset["digest"]
                    .as_str()?
                    .strip_prefix("sha256:")?
                    .to_owned(),
                file: wanted.clone(),
            })
        });
    let release = Release {
        version: version.to_owned(),
        page: latest["html_url"]
            .as_str()
            .map_or_else(|| app.releases_page(), str::to_owned),
        notes: latest["body"].as_str().unwrap_or_default().to_owned(),
        installable: false,
    };
    Ok(Some((release, download)))
}

/// Downloads `url` into the file `to`. `progress` gets the bytes received and
/// the total when it is known.
pub(crate) fn download(
    url: &str,
    to: &Path,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<(), Error> {
    let body = agent(None).get(url).call()?.into_body();
    let total = body.content_length().filter(|total| *total > 0);
    let mut from = body.into_reader();
    let mut file = std::fs::File::create(to)?;
    let mut buffer = vec![0; 1 << 16];
    let mut done = 0;
    loop {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read])?;
        done += read as u64;
        progress(done, total);
    }
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, asset: &str, digest: &str) -> Value {
        serde_json::json!({
            "tag_name": tag,
            "html_url": "https://github.com/me/app/releases/tag/x",
            "body": "What is new",
            "assets": [
                { "name": "other.zip", "browser_download_url": "https://x/other.zip" },
                { "name": asset, "browser_download_url": "https://x/app", "digest": digest },
            ],
        })
    }

    #[test]
    fn a_newer_release_comes_with_its_file() {
        let app = App::new("me/app", "0.9.0").asset("app-{tag}-{version}-linux.tar.gz");
        let json = release("v0.10.0", "app-v0.10.0-0.10.0-linux.tar.gz", "sha256:ab");
        let (release, download) = newer(&app, &json).unwrap().unwrap();
        assert_eq!(release.version, "0.10.0");
        assert_eq!(release.notes, "What is new");
        let download = download.unwrap();
        assert_eq!((&*download.url, &*download.sha256), ("https://x/app", "ab"));
    }

    #[test]
    fn the_same_or_an_older_release_is_not_offered() {
        let app = |version: &str| App::new("me/app", version).asset("a");
        let json = release("v0.10.0", "a", "sha256:ab");
        assert!(newer(&app("0.10.0"), &json).unwrap().is_none());
        assert!(newer(&app("0.11.0-rc.1"), &json).unwrap().is_none());
        assert!(newer(&app("0.10.0-rc.1"), &json).unwrap().is_some());
        let preview = release("v0.0.53-preview", "a", "sha256:ab");
        assert!(newer(&app("0.0.52-preview"), &preview).unwrap().is_some());
        assert!(newer(&app("0.0.53-preview"), &preview).unwrap().is_none());
    }

    #[test]
    fn a_release_without_a_usable_file_is_only_announced() {
        let app = App::new("me/app", "0.1.0").asset("mine.zip");
        for json in [
            release("0.2.0", "theirs.zip", "sha256:ab"),
            release("0.2.0", "mine.zip", ""),
        ] {
            let (release, download) = newer(&app, &json).unwrap().unwrap();
            assert_eq!(release.version, "0.2.0");
            assert_eq!(download, None);
        }
        assert!(newer(&app, &serde_json::json!({ "message": "Not Found" })).is_err());
    }
}
