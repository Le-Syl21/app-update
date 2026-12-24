//! A program that updates itself, without a window.
//!
//! `self_updating OWNER/NAME VERSION ASSET BINARY` looks for a newer release
//! than VERSION and installs it over itself. `APP_UPDATE_API` points it at
//! another API than GitHub's: the tests use it.

use std::sync::mpsc;

use app_update::{App, State, Updater};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [repo, version, asset, binary] = args.as_slice() else {
        eprintln!("usage: self_updating OWNER/NAME VERSION ASSET BINARY");
        std::process::exit(2);
    };
    let mut app = App::new(repo, version)
        .asset(asset)
        .binary(binary)
        .companion("companion.txt")
        .companion("not-beside-me.txt");
    if let Ok(api) = std::env::var("APP_UPDATE_API") {
        app = app.api_url(api);
    }
    let (wake, woken) = mpsc::channel();
    let updater = Updater::new(app, move || {
        let _ = wake.send(());
    });
    updater.check();
    while woken.recv().is_ok() {
        match updater.state() {
            State::Available(release) if release.installable => {
                println!("{} is out:\n{}", release.version, release.notes);
                updater.install();
            }
            State::Available(release) => {
                println!("{} is out, get it at {}", release.version, release.page);
                break;
            }
            State::Downloading(_, Some(share)) => println!("{:.0} %", share * 100.0),
            State::Installed(release) => {
                println!("{} is installed", release.version);
                updater.restart().expect("the new version starts");
                break;
            }
            State::UpToDate => {
                println!("{version} is the latest version");
                break;
            }
            State::CheckFailed(error) | State::InstallFailed(_, error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
            _ => {}
        }
    }
}
