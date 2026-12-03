# Installing

Cargo has no packages yet. To install a build from source for your user:

```sh
cargo build --release
./install.sh
```

`install.sh` copies the binary, the launcher, the icons and the app's
metadata under `~/.local` (or the prefix given as its first argument, with
`sudo` for a system-wide one). `./uninstall.sh` with the same prefix removes
them again.

Settings are kept in `~/.config/cargo-ftp`, trusted keys and certificates in
`~/.local/share/cargo-ftp`, and passwords in the desktop keyring.
