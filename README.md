<p align="center">
  <img src="data/repo/icon.svg" width="120" alt="Cargo logo">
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
shortcut. It speaks FTP, FTPS, SFTP, WebDAV and Amazon S3, with the
S3-compatible services.

## Features

- FTP, FTPS (explicit and implicit), SFTP, WebDAV and Amazon S3, with
  Backblaze B2, Cloudflare R2, Wasabi, DigitalOcean Spaces and self-hosted
  S3-compatible services.
- Every saved site is a circle in a rail beside the window, one click from
  connecting. Several sites stay connected at once, and a dot on each circle
  says which.
- Local and remote folders sit side by side, sortable and filterable, with
  back, forward and a location bar. Either pane can show a server, to copy
  between two servers.
- The transfer queue moves whole folders, runs several transfers at a time,
  resumes downloads, and follows a rule (or asks) when a file already exists.
- The console shows every command sent and every reply, per connection, with
  passwords masked.
- Synchronize compares a local folder with a server folder, shows what would
  change, and copies only that.
- A file on the server can be opened in an editor, and each save goes back to
  the server.
- Permissions are shown in the list and changed from a file's info.
- SSH server keys and TLS certificates are checked, and a new or changed one
  is shown before anything is sent. Passwords stay in the keyring.
- The Flatpak, the AppImage and the RPM and DEB packages say when a newer
  version is out.

**[All features →](docs/FEATURES.md)**

## Installing

Cargo is available for 64-bit Intel/AMD and ARM, as a Flatpak, RPM and DEB
packages, and an AppImage, from [cargo.hyprlab.co](https://cargo.hyprlab.co).
The Flatpak works on any distribution. It needs Flathub set up, for the GNOME
runtime:

```sh
flatpak install --from https://cargo.hyprlab.co/flatpak/co.hyprlab.Cargo.flatpakref
```

On Fedora you can install the RPM from its dnf repository instead, and it
updates with the rest of the system:

```sh
sudo dnf config-manager addrepo --from-repofile=https://cargo.hyprlab.co/rpm/cargo.repo
sudo dnf install cargo-ftp
```

The Debian, Ubuntu and Linux Mint package, the AppImage and the beta are
covered in [docs/INSTALLING.md](docs/INSTALLING.md). To build Cargo yourself,
see [docs/BUILDING.md](docs/BUILDING.md).

## Documentation

| | |
| --- | --- |
| [Features](docs/FEATURES.md) | The full feature list |
| [Documentation](docs/DOCUMENTATION.md) | Adding sites, connecting, moving files, Synchronize, the console, updates, permissions |
| [Keyboard shortcuts](docs/KEYBOARD_SHORTCUTS.md) | Every shortcut |
| [Installing](docs/INSTALLING.md) · [Building](docs/BUILDING.md) | Packages, the beta and building from source |
| [Contributing](docs/CONTRIBUTING.md) · [Credits](docs/CREDITS.md) | How to contribute, and who did what |
| [Release notes](docs/RELEASE_NOTES.md) · [Changelog](CHANGELOG.md) | What changed in each release |

## Privacy

Cargo sends no telemetry or analytics. Passwords, passphrases and secret keys
live in the desktop keyring, and the console never shows a password. Trusted
SSH keys are kept apart from `~/.ssh/known_hosts`, which is read but never
written. The Flatpak, the AppImage and the packages from cargo.hyprlab.co look
there for a newer version, as [Updates](docs/DOCUMENTATION.md#updates)
describes; a build from source never looks.

## AI notice

Cargo is built by a human maintainer who uses generative AI as a development
tool. The maintainer decides what gets built, reviews the results, tests every
release and signs off on everything that ships. The app itself contains no AI
and makes no requests to AI services.

Bug reports and pull requests are welcome whether or not AI tools were
involved, and everything merged is reviewed by a person.

## Contributing

Cargo is maintained by Hyprlab with the help of the open source community. Bug
reports, feature requests, design feedback, translations and code are all
welcome. Everyone whose work is in the app is named in the About window and in
[CREDITS.md](docs/CREDITS.md).

A report of something wrong, awkward or missing is worth as much as a patch,
and the console's **Save As** writes the log that usually settles it.
**[How to contribute →](docs/CONTRIBUTING.md)**

## Contact & support

- Website: [cargo.hyprlab.co](https://cargo.hyprlab.co)
- Issues: [github.com/hyprlab/cargo/issues](https://github.com/hyprlab/cargo/issues)
- Email: [hyprlab@proton.me](mailto:hyprlab@proton.me)
- Security issues: see [SECURITY.md](docs/SECURITY.md)
- [Buy me a coffee](https://buymeacoffee.com/hyprlab)

## License

Cargo is free software, licensed under the **GNU Affero General Public License
v3.0 or later** ([AGPL-3.0-or-later](LICENSE)).

© 2026 Hyprlab
