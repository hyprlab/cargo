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

```sh
flatpak-builder --user --install --force-clean build-dir co.hyprlab.Cargo.yml
```

The manifest builds with network access for crates. A manifest for Flathub
needs the crates vendored with `flatpak-cargo-generator` first.

## Tests

```sh
cargo test
```

`cargo run --example probe -- URL COMMAND` exercises one protocol from the
command line with the console printed to stderr; the comment at the top of
`examples/probe.rs` lists its commands and settings.
