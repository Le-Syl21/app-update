//! A real program updates itself from a release served by this test.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

const EXE: &str = std::env::consts::EXE_SUFFIX;

/// An example built with these tests.
fn example(name: &str) -> PathBuf {
    let status = Command::new(env!("CARGO"))
        .args(["build", "--quiet", "--example", name])
        .status()
        .unwrap();
    assert!(status.success());
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("target"),
        PathBuf::from,
    );
    target.join("debug/examples").join(format!("{name}{EXE}"))
}

fn sha256(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .fold(String::new(), |mut hex, byte| {
            use std::fmt::Write;
            write!(hex, "{byte:02x}").unwrap();
            hex
        })
}

/// Serves the release `v0.2.0` of `me/app`, with one file, and returns the
/// address of its API.
fn github(file: &str, content: Vec<u8>, digest: &str) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    let release = format!(
        r#"{{"tag_name":"v0.2.0","html_url":"{url}/page","body":"Better","assets":[
            {{"name":"{file}","browser_download_url":"{url}/download","digest":"sha256:{digest}"}}]}}"#
    );
    let content = Arc::new(content);
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let request = lines.next().unwrap().unwrap();
            while !lines.next().unwrap().unwrap().is_empty() {}
            let (status, body) = match request.split(' ').nth(1).unwrap() {
                "/repos/me/app/releases/latest" => ("200 OK", release.as_bytes()),
                "/download" => ("200 OK", content.as_slice()),
                _ => ("404 Not Found", b"{}".as_slice()),
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
        }
    });
    url
}

fn tar_gz(files: &[(&str, &[u8])]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    for (name, data) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        tar.append_data(&mut header, name, *data).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
    for (name, data) in files {
        zip.start_file(*name, options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn run(program: &Path, api: &str, asset: &str, version: &str) -> Output {
    Command::new(program)
        .args(["me/app", version, asset, "app"])
        .env("APP_UPDATE_API", api)
        .output()
        .unwrap()
}

/// What the new version wrote when it started.
fn started(folder: &Path) -> Option<String> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        if let Ok(text) = fs::read_to_string(folder.join("started.txt")) {
            return Some(text);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

fn read(path: impl AsRef<Path>) -> Vec<u8> {
    let mut data = Vec::new();
    fs::File::open(path)
        .unwrap()
        .read_to_end(&mut data)
        .unwrap();
    data
}

#[test]
fn a_program_updates_itself_and_restarts() {
    let old = example("self_updating");
    let new = read(example("new_version"));
    let exe = format!("app-0.2.0/app{EXE}");
    let files: [(&str, &[u8]); 3] = [
        (&exe, &new),
        ("app-0.2.0/companion.txt", b"new companion"),
        ("app-0.2.0/not-beside-me.txt", b"nobody asked"),
    ];
    for (asset, content) in [
        ("app-0.2.0.tar.gz", tar_gz(&files)),
        ("app-0.2.0.zip", zip(&files)),
    ] {
        let folder = tempfile::tempdir().unwrap();
        // The name of the program on disk is the user's business.
        let program = folder.path().join(format!("my app{EXE}"));
        fs::copy(&old, &program).unwrap();
        fs::write(folder.path().join("companion.txt"), "old companion").unwrap();
        let digest = sha256(&content);
        let api = github(asset, content, &digest);
        let pattern = asset.replace("0.2.0", "{version}");

        let output = run(&program, &api, &pattern, "0.1.0");
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{output:?}");
        assert!(said.contains("0.2.0 is out:\nBetter"), "{said}");
        assert!(said.contains("100 %"), "{said}");
        assert_eq!(
            started(folder.path()).as_deref(),
            Some(format!("me/app 0.1.0 {pattern} app").as_str())
        );
        assert_eq!(read(&program), new);
        assert_eq!(read(folder.path().join("companion.txt")), b"new companion");
        assert!(!folder.path().join("not-beside-me.txt").exists());
    }
}

/// A macOS archive may hold `app -> My App.app/Contents/MacOS/app`.
#[cfg(unix)]
#[test]
fn a_link_to_the_program_is_not_the_program() {
    let new = read(example("new_version"));
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    let mut link = tar::Header::new_gnu();
    link.set_entry_type(tar::EntryType::Symlink);
    link.set_size(0);
    tar.append_link(&mut link, "app", "folder/app").unwrap();
    let mut file = tar::Header::new_gnu();
    file.set_size(new.len() as u64);
    file.set_mode(0o755);
    tar.append_data(&mut file, "folder/app", new.as_slice())
        .unwrap();
    let content = tar.into_inner().unwrap().finish().unwrap();
    let digest = sha256(&content);
    let api = github("app.tar.gz", content, &digest);

    let folder = tempfile::tempdir().unwrap();
    let program = folder.path().join("app");
    fs::copy(example("self_updating"), &program).unwrap();
    let output = run(&program, &api, "app.tar.gz", "0.1.0");
    assert!(output.status.success(), "{output:?}");
    assert!(started(folder.path()).is_some());
    assert!(!program.is_symlink());
    assert_eq!(read(&program), new);
}

#[test]
fn a_damaged_download_changes_nothing() {
    let old = example("self_updating");
    let folder = tempfile::tempdir().unwrap();
    let program = folder.path().join(format!("app{EXE}"));
    fs::copy(&old, &program).unwrap();
    let exe = format!("app{EXE}");
    let content = tar_gz(&[(&exe, b"something else")]);
    let api = github("app.tar.gz", content, &sha256(b"what GitHub has"));
    let output = run(&program, &api, "app.tar.gz", "0.1.0");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("SHA-256"),
        "{output:?}"
    );
    assert_eq!(read(&program), read(&old));
    assert_eq!(
        fs::read_dir(folder.path()).unwrap().count(),
        1,
        "nothing is left behind"
    );
}

#[test]
fn the_latest_version_has_nothing_to_offer() {
    let api = github("app.tar.gz", Vec::new(), "");
    let output = run(&example("self_updating"), &api, "app.tar.gz", "0.2.0");
    assert_eq!(output.stdout, b"0.2.0 is the latest version\n");
}

#[cfg(target_os = "macos")]
#[test]
fn a_signed_bundle_is_replaced_and_its_signature_holds() {
    /// `app/My App.app` with `program` inside, signed.
    fn bundle(folder: &Path, program: &Path, version: &str) -> PathBuf {
        let app = folder.join("My App.app");
        fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        fs::copy(program, app.join("Contents/MacOS/app")).unwrap();
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict>\
             <key>CFBundleExecutable</key><string>app</string>\
             <key>CFBundleIdentifier</key><string>io.github.le-syl21.app-update-test</string>\
             <key>CFBundlePackageType</key><string>APPL</string>\
             <key>LSUIElement</key><true/>\
             <key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"
        );
        fs::write(app.join("Contents/Info.plist"), plist).unwrap();
        run_ok(Command::new("codesign").args(["-s", "-"]).arg(&app));
        app
    }
    fn run_ok(command: &mut Command) {
        let output = command.output().unwrap();
        assert!(output.status.success(), "{command:?}: {output:?}");
    }

    let folder = tempfile::tempdir().unwrap();
    let release = tempfile::tempdir().unwrap();
    let app = bundle(folder.path(), &example("self_updating"), "0.1.0");
    let archive = release.path().join("app.zip");
    let release = release.path().join("release");
    fs::create_dir(&release).unwrap();
    bundle(&release, &example("new_version"), "0.2.0");
    fs::write(release.join("companion.txt"), "new companion").unwrap();
    fs::write(folder.path().join("companion.txt"), "old companion").unwrap();
    run_ok(
        Command::new("ditto")
            .args(["-c", "-k"])
            .args([&release, &archive]),
    );
    let content = read(&archive);
    let digest = sha256(&content);
    let api = github("app.zip", content, &digest);

    let output = run(&app.join("Contents/MacOS/app"), &api, "app.zip", "0.1.0");
    assert!(output.status.success(), "{output:?}");
    // Before the new version writes in its own bundle, which it should not do.
    let plist = String::from_utf8(read(app.join("Contents/Info.plist"))).unwrap();
    assert!(plist.contains("0.2.0"));
    assert_eq!(
        started(&app.join("Contents/MacOS")).as_deref(),
        Some("me/app 0.1.0 app.zip app")
    );
    assert_eq!(read(folder.path().join("companion.txt")), b"new companion");
    fs::remove_file(app.join("Contents/MacOS/started.txt")).unwrap();
    run_ok(
        Command::new("codesign")
            .args(["--verify", "--strict"])
            .arg(&app),
    );
    assert_eq!(
        fs::read_dir(folder.path()).unwrap().count(),
        2,
        "nothing is left behind"
    );
}
