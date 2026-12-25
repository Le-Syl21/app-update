//! Where the program is, and how its files are replaced.

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::{App, Error};

/// The folder an update works in, beside the program: same disk, so the last
/// step is only renames.
const WORK_PREFIX: &str = ".app-update-";

/// What is replaced by an update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// A program, with maybe other files beside it.
    Program(PathBuf),
    /// A macOS bundle: the whole `.app` folder.
    Bundle(PathBuf),
}

impl Place {
    pub(crate) fn find(exe: Option<&Path>) -> io::Result<Self> {
        let exe = match exe {
            Some(path) => path.to_owned(),
            None => std::env::current_exe()?,
        };
        // Behind a link, the file to replace is the target. Windows gives a
        // `\\?\` path here, which some programs do not take: leave it alone.
        let exe = if cfg!(windows) {
            exe
        } else {
            exe.canonicalize()?
        };
        Ok(bundle_of(&exe).map_or(Self::Program(exe), Self::Bundle))
    }

    fn path(&self) -> &Path {
        match self {
            Self::Program(path) | Self::Bundle(path) => path,
        }
    }

    fn folder(&self) -> &Path {
        self.path().parent().unwrap_or(Path::new("."))
    }

    /// Whether the program can be replaced by its user. One that a Linux
    /// package installed is left to the package, even for root.
    pub(crate) fn writable(&self) -> bool {
        let packaged = cfg!(target_os = "linux")
            && self.folder().starts_with("/usr")
            && !self.folder().starts_with("/usr/local");
        !packaged && self.work_folder().is_ok()
    }

    pub(crate) fn work_folder(&self) -> io::Result<tempfile::TempDir> {
        tempfile::Builder::new()
            .prefix(WORK_PREFIX)
            .tempdir_in(self.folder())
    }

    /// Windows does not delete a program that is running: the old version stays
    /// in its work folder until the next start. A recent folder may belong to
    /// an update in progress.
    pub(crate) fn remove_leftovers(&self) {
        let Ok(entries) = std::fs::read_dir(self.folder()) else {
            return;
        };
        for entry in entries.flatten() {
            let ours = entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(WORK_PREFIX));
            let old = || {
                let age = entry.metadata().ok()?.modified().ok()?.elapsed().ok()?;
                Some(age > Duration::from_secs(600))
            };
            if ours && old() == Some(true) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    /// Puts the content of `archive` in place. `work` is the work folder.
    pub(crate) fn install(&self, app: &App, archive: &Path, work: &Path) -> Result<(), Error> {
        let unpacked = work.join("new");
        unpack(archive, &unpacked)?;
        let (new, target) = match self {
            Self::Bundle(bundle) => {
                let new = find(&unpacked, &|path| {
                    path.extension().is_some_and(|e| e == "app")
                        && path.join("Contents/MacOS").join(&app.binary).is_file()
                })
                .ok_or_else(|| format!("no .app with {} in the download", app.binary))?;
                (new, bundle)
            }
            Self::Program(exe) => {
                let name = format!("{}{}", app.binary, std::env::consts::EXE_SUFFIX);
                // Not a link: moved out of the archive, it would lead nowhere.
                let new = find(&unpacked, &|path| {
                    path.is_file()
                        && !path.is_symlink()
                        && path.file_name().is_some_and(|n| n == name.as_str())
                })
                .ok_or_else(|| format!("no {name} in the download"))?;
                make_executable(&new)?;
                (new, exe)
            }
        };
        let mut moves = Vec::new();
        for companion in &app.companions {
            let (from, to) = (
                new.with_file_name(companion),
                target.with_file_name(companion),
            );
            if from.exists() && to.exists() {
                moves.push((from, to));
            }
        }
        // Last: the program only changes once the rest is there.
        moves.push((new, target.clone()));
        replace_all(&moves, &work.join("old"))?;
        Ok(())
    }

    /// The command that starts the program.
    pub(crate) fn command(&self, args: impl Iterator<Item = OsString>) -> Command {
        match self {
            Self::Program(exe) => {
                let mut command = Command::new(exe);
                command.args(args);
                command
            }
            Self::Bundle(bundle) => {
                let mut command = Command::new("/usr/bin/open");
                command.arg("-n").arg(bundle).arg("--args").args(args);
                command
            }
        }
    }
}

/// The `.app` folder a program is in, on macOS.
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (cfg!(target_os = "macos")
        && macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then(|| bundle.to_owned())
}

pub(crate) fn check_sha256(file: &Path, expected: &str) -> Result<(), Error> {
    let mut file = std::fs::File::open(file)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    let same = expected.len() == 64
        && hash.finalize().iter().enumerate().all(|(i, byte)| {
            expected
                .get(2 * i..2 * i + 2)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                == Some(*byte)
        });
    if same {
        Ok(())
    } else {
        Err("the download is damaged: its SHA-256 is not the one GitHub gives".into())
    }
}

fn unpack(archive: &Path, into: &Path) -> Result<(), Error> {
    // `ditto` keeps what the signature of a bundle covers (links, attributes).
    if cfg!(target_os = "macos") && archive.extension().is_some_and(|e| e == "zip") {
        let status = Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .args([archive, into])
            .status()?;
        return if status.success() {
            Ok(())
        } else {
            Err("the download could not be unpacked".into())
        };
    }
    std::fs::create_dir_all(into)?;
    let file = std::fs::File::open(archive)?;
    if archive.extension().is_some_and(|e| e == "zip") {
        // Refuses the paths that lead outside of the folder.
        zip::ZipArchive::new(file)?.extract(into)?;
    } else {
        // So does tar, which skips them.
        tar::Archive::new(flate2::read::GzDecoder::new(file)).unpack(into)?;
    }
    Ok(())
}

/// The first path `wanted` accepts, the nearest to `folder` first.
fn find(folder: &Path, wanted: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let mut level = vec![folder.to_owned()];
    while !level.is_empty() {
        let mut next = Vec::new();
        for folder in level {
            let mut entries: Vec<_> = std::fs::read_dir(folder)
                .ok()?
                .flatten()
                .map(|entry| entry.path())
                .collect();
            entries.sort();
            if let Some(found) = entries.iter().find(|path| wanted(path)) {
                return Some(found.clone());
            }
            next.extend(
                entries
                    .into_iter()
                    .filter(|path| path.is_dir() && !path.is_symlink()),
            );
        }
        level = next;
    }
    None
}

#[cfg(unix)]
fn make_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)]
fn make_executable(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Moves every `(new, target)`, the old ones into `old`. All of them or none:
/// at the first failure the old ones come back.
fn replace_all(moves: &[(PathBuf, PathBuf)], old: &Path) -> io::Result<()> {
    std::fs::create_dir_all(old)?;
    let mut undo: Vec<(PathBuf, &Path)> = Vec::new();
    for (index, (new, target)) in moves.iter().enumerate() {
        let kept = old.join(index.to_string());
        let result = rename(target, &kept).and_then(|()| {
            undo.push((kept, target));
            rename(new, target)
        });
        if let Err(e) = result {
            for (kept, target) in undo.into_iter().rev() {
                // The new one may already be there.
                let _ = rename(target, new);
                let _ = rename(&kept, target);
            }
            return Err(e);
        }
    }
    Ok(())
}

/// On Windows an antivirus often holds a new file for a moment.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut result = std::fs::rename(from, to);
    for _ in 0..20 {
        if !cfg!(windows) || result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        result = std::fs::rename(from, to);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn the_old_files_come_back_when_one_cannot_be_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        write(&at("lib"), "old lib");
        write(&at("app"), "old app");
        write(&at("new/lib"), "new lib");
        // "new/app" is missing
        let moves = [(at("new/lib"), at("lib")), (at("new/app"), at("app"))];
        assert!(replace_all(&moves, &at("kept")).is_err());
        assert_eq!(std::fs::read_to_string(at("lib")).unwrap(), "old lib");
        assert_eq!(std::fs::read_to_string(at("app")).unwrap(), "old app");
        write(&at("new/lib"), "new lib");
        write(&at("new/app"), "new app");
        replace_all(&moves, &at("kept")).unwrap();
        assert_eq!(std::fs::read_to_string(at("lib")).unwrap(), "new lib");
        assert_eq!(std::fs::read_to_string(at("app")).unwrap(), "new app");
    }

    #[test]
    fn the_nearest_program_is_the_one() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("a/b/app"), "deep");
        write(&dir.path().join("z/app"), "near");
        let found = find(dir.path(), &|p| p.is_file() && p.ends_with("app")).unwrap();
        assert_eq!(found, dir.path().join("z/app"));
    }

    #[test]
    fn a_checksum_that_differs_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        write(&file, "abc");
        let good = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        assert!(check_sha256(&file, good).is_ok());
        assert!(check_sha256(&file, &good.replace('B', "C")).is_err());
        assert!(check_sha256(&file, "").is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_bundle_is_replaced_as_a_whole() {
        let exe = Path::new("/Applications/My App.app/Contents/MacOS/my-app");
        assert_eq!(bundle_of(exe), Some("/Applications/My App.app".into()));
        assert_eq!(bundle_of(Path::new("/usr/local/bin/my-app")), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_packaged_program_is_left_to_its_package() {
        assert!(!Place::Program("/usr/bin/app".into()).writable());
        assert!(!Place::Program("/nowhere/app".into()).writable());
        let dir = tempfile::tempdir().unwrap();
        assert!(Place::Program(dir.path().join("app")).writable());
    }
}
