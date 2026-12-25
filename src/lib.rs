//! Offer the latest GitHub release of a desktop app, install it and restart.
//!
//! The network and the disk are on a background thread. The app reads
//! [`Updater::state`] when it draws, and calls [`Updater::install`] when the
//! user says yes. There is no window in this crate: every app draws the offer
//! its own way, in its own languages.
//!
//! ```no_run
//! use app_update::{App, State, Updater};
//!
//! let app = App::new("Le-Syl21/os_switcher", env!("CARGO_PKG_VERSION"))
//!     .asset("os-switcher-gui-{tag}-linux-x86_64.tar.gz")
//!     .binary("os-switcher-gui");
//! // The closure wakes the window up, e.g. `move || ctx.request_repaint()`.
//! let updater = Updater::new(app, || {});
//! updater.check();
//!
//! // In the drawing code:
//! match updater.state() {
//!     State::Available(release) if release.installable => {
//!         println!("{} is out", release.version); // a button: updater.install()
//!     }
//!     State::Available(release) => println!("get it at {}", release.page),
//!     State::Installed(_) => {
//!         updater.restart()?; // then close the window
//!     }
//!     _ => {}
//! }
//! # Ok::<(), std::io::Error>(())
//! ```
//!
//! What an update does:
//!
//! 1. downloads the file of the release for this system, and checks it against
//!    the SHA-256 GitHub publishes for it. No checksum, no update;
//! 2. replaces the running program, and the [companion files](App::companion)
//!    beside it. On macOS a program inside a `.app` is replaced with its whole
//!    bundle (another executable in the same bundle would break its signature),
//!    and its companions are those beside the bundle;
//! 3. leaves the old version in place when anything fails.
//!
//! A program that cannot replace itself (installed by a package, run from an
//! `AppImage` or a read-only disk image) gets [`Release::installable`] false: send
//! the user to [`Release::page`].

mod github;
mod install;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use install::Place;

/// The app to update, and how its releases are named.
#[derive(Clone, Debug)]
pub struct App {
    repo: String,
    version: String,
    asset: String,
    binary: String,
    companions: Vec<String>,
    api: Option<String>,
    exe: Option<PathBuf>,
}

impl App {
    /// `repo` is `"owner/name"` on GitHub, `version` the running version
    /// (`env!("CARGO_PKG_VERSION")`).
    ///
    /// To see your offer before there is something to offer, run a debug build
    /// with `APP_UPDATE_AS=0.0.1`: it takes itself for that version.
    #[must_use]
    pub fn new(repo: impl Into<String>, version: impl Into<String>) -> Self {
        let pretended = if cfg!(debug_assertions) {
            std::env::var("APP_UPDATE_AS").ok()
        } else {
            None
        };
        Self {
            repo: repo.into(),
            version: pretended.unwrap_or_else(|| version.into()),
            asset: String::new(),
            binary: String::new(),
            companions: Vec::new(),
            api: None,
            exe: None,
        }
    }

    /// The name of the file to download for this system: a `.tar.gz` or a
    /// `.zip`. `{version}` and `{tag}` become those of the release (`0.2.0` and
    /// `v0.2.0`).
    #[must_use]
    pub fn asset(mut self, name: impl Into<String>) -> Self {
        self.asset = name.into();
        self
    }

    /// The program inside the archive, without `.exe`. The archive may hold it
    /// at its root, in a folder, or in a `.app` bundle.
    #[must_use]
    pub fn binary(mut self, name: impl Into<String>) -> Self {
        self.binary = name.into();
        self
    }

    /// Another file of the archive to replace, beside the program or its `.app`
    /// bundle (a library, a plugin). It is skipped when it is not there already.
    #[must_use]
    pub fn companion(mut self, name: impl Into<String>) -> Self {
        self.companions.push(name.into());
        self
    }

    /// Another GitHub API than `https://api.github.com` (GitHub Enterprise, a
    /// test server).
    #[must_use]
    pub fn api_url(mut self, url: impl Into<String>) -> Self {
        self.api = Some(url.into());
        self
    }

    /// Update this program instead of the running one.
    #[must_use]
    pub fn executable(mut self, path: impl Into<PathBuf>) -> Self {
        self.exe = Some(path.into());
        self
    }

    /// The page of the project's latest release, for a link that is always
    /// there.
    #[must_use]
    pub fn releases_page(&self) -> String {
        format!("https://github.com/{}/releases/latest", self.repo)
    }
}

/// A release newer than the running version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// Its version, without the `v` of the tag.
    pub version: String,
    /// Its page on GitHub.
    pub page: String,
    /// Its notes, in Markdown.
    pub notes: String,
    /// Whether [`Updater::install`] can work here. When false, there is only
    /// the page: the program is not in a folder it can write to, or the release
    /// has no file for this system.
    pub installable: bool,
}

/// Where the update is.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Nothing was asked yet.
    Idle,
    /// The latest release is being looked up.
    Checking,
    /// The running version is the latest.
    UpToDate,
    /// The lookup failed: no network, most of the time. Worth telling only to
    /// someone who asked for it.
    CheckFailed(String),
    /// A newer release: offer it.
    Available(Release),
    /// It is being downloaded; the share is from 0 to 1, when it is known.
    Downloading(Release, Option<f32>),
    /// It is being checked and put in place.
    Installing(Release),
    /// It is in place: [`Updater::restart`] starts it.
    Installed(Release),
    /// It could not be installed, and the running version is untouched.
    InstallFailed(Release, String),
}

impl State {
    /// The release this state is about.
    #[must_use]
    pub fn release(&self) -> Option<&Release> {
        match self {
            Self::Available(r)
            | Self::Downloading(r, _)
            | Self::Installing(r)
            | Self::Installed(r)
            | Self::InstallFailed(r, _) => Some(r),
            _ => None,
        }
    }

    fn busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading(..) | Self::Installing(_) | Self::Installed(_)
        )
    }
}

/// What the download needs to know, found by the check.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Download {
    url: String,
    file: String,
    sha256: String,
}

struct Inner {
    app: App,
    /// Found at the start: once replaced, a running program no longer knows
    /// its own path (Linux says `/path/app (deleted)`).
    place: Result<Place, String>,
    wake: Box<dyn Fn() + Send + Sync>,
    state: Mutex<(State, Option<Download>)>,
}

/// Looks for the latest release and installs it, in the background. Cheap to
/// clone: every clone is the same updater.
#[derive(Clone)]
pub struct Updater(Arc<Inner>);

impl Updater {
    /// `wake` is called from the background thread at every change of state, to
    /// have the window drawn again.
    pub fn new(app: App, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let place = Place::find(app.exe.as_deref()).map_err(|e| e.to_string());
        if let Ok(place) = &place {
            place.remove_leftovers();
        }
        Self(Arc::new(Inner {
            app,
            place,
            wake: Box::new(wake),
            state: Mutex::new((State::Idle, None)),
        }))
    }

    /// Where the update is now.
    #[must_use]
    pub fn state(&self) -> State {
        self.lock().0.clone()
    }

    /// The app this updater looks after.
    #[must_use]
    pub fn app(&self) -> &App {
        &self.0.app
    }

    /// Looks for a newer release. Does nothing while something is going on.
    pub fn check(&self) {
        {
            let mut state = self.lock();
            if state.0.busy() {
                return;
            }
            *state = (State::Checking, None);
        }
        (self.0.wake)();
        self.spawn(|this| {
            let (state, download) = match look_up(&this.0.app, this.0.place.as_ref().ok()) {
                Ok(Some((release, download))) => (State::Available(release), download),
                Ok(None) => (State::UpToDate, None),
                Err(e) => (State::CheckFailed(e.to_string()), None),
            };
            *this.lock() = (state, download);
        });
    }

    /// Installs the release that was found. Does nothing when there is none, or
    /// when it is not [installable](Release::installable). After a failure, it
    /// tries again.
    pub fn install(&self) {
        let (release, download) = {
            let mut state = self.lock();
            let (State::Available(release) | State::InstallFailed(release, _)) = &state.0 else {
                return;
            };
            let Some(download) = state.1.clone().filter(|_| release.installable) else {
                return;
            };
            let release = release.clone();
            state.0 = State::Downloading(release.clone(), None);
            (release, download)
        };
        (self.0.wake)();
        self.spawn(move |this| {
            let result = this.download_and_install(&release, &download);
            this.lock().0 = match result {
                Ok(()) => State::Installed(release),
                Err(e) => State::InstallFailed(release, e.to_string()),
            };
        });
    }

    fn download_and_install(&self, release: &Release, download: &Download) -> Result<(), Error> {
        let place = self.place()?;
        let folder = place.work_folder()?;
        let archive = folder.path().join(&download.file);
        let mut shown = u64::MAX;
        github::download(&download.url, &archive, &mut |done, total| {
            // One wake-up per percent (or per MiB), not per chunk.
            let step = total.map_or(done >> 20, |total| done * 100 / total.max(1));
            if step != shown {
                shown = step;
                #[allow(clippy::cast_precision_loss)]
                let share = total.map(|total| done as f32 / total.max(1) as f32);
                self.set(State::Downloading(release.clone(), share));
            }
        })?;
        self.set(State::Installing(release.clone()));
        install::check_sha256(&archive, &download.sha256)?;
        place.install(&self.0.app, &archive, folder.path())?;
        Ok(())
    }

    /// Starts the program again, now the new version, with the same arguments.
    /// It does not stop the running one: close the window after it.
    ///
    /// # Errors
    ///
    /// When the program cannot be started.
    pub fn restart(&self) -> std::io::Result<()> {
        self.place()
            .map_err(std::io::Error::other)?
            .command(std::env::args_os().skip(1))
            .spawn()
            .map(drop)
    }

    fn place(&self) -> Result<&Place, String> {
        self.0.place.as_ref().map_err(Clone::clone)
    }

    fn set(&self, state: State) {
        self.lock().0 = state;
        (self.0.wake)();
    }

    fn lock(&self) -> MutexGuard<'_, (State, Option<Download>)> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn spawn(&self, work: impl FnOnce(&Self) + Send + 'static) {
        let this = self.clone();
        std::thread::spawn(move || {
            work(&this);
            (this.0.wake)();
        });
    }
}

type Error = Box<dyn std::error::Error + Send + Sync>;

/// The latest release when it is newer, and its file for this system.
fn look_up(app: &App, place: Option<&Place>) -> Result<Option<(Release, Option<Download>)>, Error> {
    let api = app.api.as_deref().unwrap_or("https://api.github.com");
    let latest = github::latest(api, &app.repo)?;
    let Some((mut release, download)) = github::newer(app, &latest)? else {
        return Ok(None);
    };
    release.installable = download.is_some() && place.is_some_and(Place::writable);
    Ok(Some((release, download)))
}
