<p align="center">
  <img src="data/repo/icon.svg" width="120" alt="Cargo icon">
</p>

<h1 align="center">Cargo</h1>

<p align="center">
  A GNOME-native file transfer client built with Rust and libadwaita.
</p>

<p align="center">
  <a href="https://cargo.hyprlab.co">Website</a> ·
  <a href="docs/FEATURES.md">Features</a> ·
  <a href="docs/DOCUMENTATION.md">Documentation</a> ·
  <a href="https://github.com/hyprlab/cargo/releases">Releases</a>
  <br>
  <img alt="License: AGPL-3.0" src="https://img.shields.io/badge/license-AGPL--3.0-blue">
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="data/repo/screenshot-dark.png">
    <img src="data/repo/screenshot.png" width="900" alt="Cargo connected to a server: this computer's files on the left, the server's on the right">
  </picture>
</p>

---

Cargo is a file transfer client for the GNOME desktop, written in Rust with
GTK 4 and libadwaita. This computer's files sit on the left, the server's on
the right, and files move between them by dragging, double-clicking or a
shortcut.

It speaks FTP, FTPS, SFTP, WebDAV and Amazon S3 (with the S3-compatible
services: Backblaze B2, Cloudflare R2, Wasabi, DigitalOcean Spaces and
self-hosted ones).

## Features

- **The site rail.** Every saved site is a circle beside the window, one click
  from connecting. Several sites stay connected at once; a dot on each circle
  says which.
- **Two panes.** Local and remote folders side by side, sortable, filterable,
  with back, forward and a location bar.
- **The transfer queue.** Whole folders, several transfers at a time, resumed
  downloads, and a rule (or a question) for files that already exist.
- **The console.** Every command sent and every reply, per connection, with
  passwords masked.
- **Synchronize.** Compare a local folder with a server folder, see what
  would change, and copy only that.
- **Remote editing.** Open a file on the server in an editor; each save goes
  back to the server.
- **Permissions.** Shown in the list and changed from a file's info.
- **Trust.** SSH server keys and TLS certificates are checked, and a new or
  changed one is shown before anything is sent. Passwords stay in the keyring.

More in [docs/FEATURES.md](docs/FEATURES.md).

## Screenshots

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="data/repo/screenshots/synchronize-dark.png">
    <img src="data/repo/screenshots/synchronize.png" width="900" alt="Synchronize comparing a local folder with a server folder">
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="data/repo/screenshots/site-editor-dark.png">
    <img src="data/repo/screenshots/site-editor.png" width="900" alt="The site editor, with the site's circle at the top">
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="data/repo/screenshots/settings-dark.png">
    <img src="data/repo/screenshots/settings.png" width="720" alt="Settings, on the General page">
  </picture>
</p>

## Install

Cargo 1.0 is in beta, for 64-bit Intel/AMD and ARM, as a Flatpak, RPM and DEB
packages, and an AppImage, from [cargo.hyprlab.co](https://cargo.hyprlab.co).
[docs/INSTALLING.md](docs/INSTALLING.md) has the commands, and
[docs/BUILDING.md](docs/BUILDING.md) builds it from source.

## Documentation

[docs/README.md](docs/README.md) lists everything: how to use the app, the
keyboard shortcuts, building, contributing and how releases are made.
Reports, translations and code are welcome: see
[docs/CONTRIBUTING.md](docs/CONTRIBUTING.md).

## AI notice

Cargo is built by a human maintainer who uses generative AI as a development
tool. The maintainer decides what gets built, reviews the results, tests every
release and signs off on everything that ships. The app itself contains no AI
and makes no requests to AI services.

Bug reports and pull requests are welcome whether or not AI tools were
involved, and everything merged is reviewed by a person.

## License

Cargo is free software under the [GNU Affero General Public License, version 3
or later](LICENSE).
