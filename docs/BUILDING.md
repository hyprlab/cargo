# Building

## Dependencies

- Rust 1.85 or newer (`rustup` or the distribution's package).
- GTK 4.14 or newer and libadwaita 1.7 or newer, with their development
  files.
- gettext.

On Fedora:

```sh
sudo dnf install gcc gtk4-devel libadwaita-devel gettext-devel
```

On Debian and Ubuntu:

```sh
sudo apt install build-essential libgtk-4-dev libadwaita-1-dev gettext
```

The TLS, SSH and S3 code is pure Rust: no OpenSSL or libssh is needed.

## Build and run

```sh
cargo build --release
./target/release/cargo-ftp
```

The binary is called `cargo-ftp`, not `cargo`, so it never shadows Rust's own
`cargo` on the path.

## Flatpak

The manifests build from a release tag, offline, so the crates are listed
first:

```sh
flatpak run --command=flatpak-cargo-generator org.flatpak.Builder Cargo.lock -o cargo-sources.json
tools/build-flatpak.sh --beta          # Cargo-Beta-x86_64.flatpak, from the pinned tag
tools/local-manifest.sh                # a manifest that builds the working tree instead
```

`co.hyprlab.Cargo.yml` is the stable app and `co.hyprlab.Cargo.Beta.yml` the
beta, which builds with the `beta` feature.

## Packages

```sh
tools/build-packages.sh all            # the RPM (in fedora:44) and the DEB (in debian:trixie)
tools/build-appimage.sh                # Cargo-x86_64.AppImage
tools/check-package.sh FILE            # install-check a package in a clean container
```

A version with a prerelease (`1.0.0-beta.1`) builds the beta packages,
`cargo-ftp-beta`, which install beside the stable `cargo-ftp`. The aarch64
builds run on GitHub's ARM runners when a tag is pushed
(`.github/workflows/build-arm64.yml`, `build-appimage.yml`).

## Tests

```sh
cargo test
```

`cargo run --example probe -- URL COMMAND` exercises one protocol from the
command line with the console printed to stderr; the comment at the top of
`examples/probe.rs` lists its commands and settings.
