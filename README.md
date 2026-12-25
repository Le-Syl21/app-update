# app-update

[![crates.io](https://img.shields.io/crates/v/app-update.svg)](https://crates.io/crates/app-update)
[![docs.rs](https://docs.rs/app-update/badge.svg)](https://docs.rs/app-update)

Offer the latest GitHub release of a desktop app, install it and restart, on
Linux, Windows and macOS.

The work is on a background thread. Your app reads a state when it draws, and
calls `install()` when the user says yes. There is no window in this crate, so
the offer looks like the rest of your app, in its languages, with any toolkit.

```rust
let app = App::new("me/my-app", env!("CARGO_PKG_VERSION"))
    .asset("my-app-{version}-linux-x86_64.tar.gz")
    .binary("my-app");
let ctx = egui_ctx.clone();
let updater = Updater::new(app, move || ctx.request_repaint());
updater.check();

// While drawing:
match updater.state() {
    State::Available(release) if release.installable => {
        if ui.button(format!("Update to {}", release.version)).clicked() {
            updater.install();
        }
    }
    State::Available(release) => {
        ui.hyperlink_to(format!("{} is out", release.version), release.page);
    }
    State::Downloading(_, Some(share)) => {
        ui.add(egui::ProgressBar::new(share));
    }
    State::Installed(_) => {
        if ui.button("Restart").clicked() && updater.restart().is_ok() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
    _ => {}
}
```

## What it takes care of

- **Nothing unchecked is installed.** The download must have the SHA-256 that
  GitHub publishes for the file. A release without one is announced, not
  installed.
- **All or nothing.** The files are unpacked beside the program, then moved in
  place. If one of them cannot be, the old ones come back.
- **macOS bundles.** A program inside a `.app` is replaced with its whole
  bundle, so the signature stays valid.
- **Companion files.** A plugin or a library beside the program (or beside its
  `.app`) follows it: `.companion("libmine.so")`.
- **Windows.** A running program cannot be deleted, but it can be moved: the old
  one goes at a later start.
- **Programs that cannot replace themselves**: installed by a package, run from an
  AppImage, in a folder of the administrator. `installable` is then false, and
  you have the page of the release to send people to.

It asks `api.github.com` for the latest release when you call `check()`, and
sends nothing else. Pre-releases and drafts are never offered.

## See it before your next release

In a debug build, `APP_UPDATE_AS=0.0.1 cargo run` takes itself for version 0.0.1
and offers your latest release. Accepting it really installs it, over the debug
build.

## What you need to publish

A GitHub release with a tag such as `v1.2.3` (or `1.2.3`), and for each system a
`.tar.gz` or a `.zip` with the program at its root, in a folder, or in a `.app`.

## See also

[`self_update`](https://crates.io/crates/self_update) covers more hosts (GitLab,
Gitea, S3…) and command-line programs.

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), as you prefer.

Questions, bugs: [open an issue](https://github.com/Le-Syl21/app-update/issues), or come to
[the Discord](https://discord.gg/T37DYHmt2j).
