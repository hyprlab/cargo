# Installing

Builds are published for 64-bit Intel/AMD (`x86_64`) and ARM (`aarch64`) at
[cargo.hyprlab.co](https://cargo.hyprlab.co), and attached to each
[GitHub release](https://github.com/hyprlab/cargo/releases).

## Flatpak

Flatpak needs Flathub set up, for the GNOME runtime. Then:

```sh
flatpak install --from https://cargo.hyprlab.co/flatpak/co.hyprlab.Cargo.flatpakref
```

Updates arrive through the app store or `flatpak update`.

## Fedora and other RPM distributions

```sh
sudo dnf config-manager addrepo --from-repofile=https://cargo.hyprlab.co/rpm/cargo.repo
sudo dnf install cargo-ftp
```

## Debian, Ubuntu and Linux Mint

```sh
sudo curl -fsSLo /etc/apt/sources.list.d/cargo.sources https://cargo.hyprlab.co/deb/cargo.sources
sudo apt update
sudo apt install cargo-ftp
```

The packages need GTK 4.14 and libadwaita 1.7 or newer.

## AppImage

Download the AppImage for the processor from
[cargo.hyprlab.co](https://cargo.hyprlab.co), make it executable and run it.
It knows where its updates come from: it [updates itself](DOCUMENTATION.md#updates),
and Gear Lever or `appimageupdatetool` keep it current too.

## The beta

The beta installs as its own app, **Cargo (beta)**, with the app ID
`co.hyprlab.Cargo.Beta` and the package name `cargo-ftp-beta`, so it sits
beside the stable release. Both share the same sites and settings.

```sh
flatpak install --from https://cargo.hyprlab.co/flatpak/co.hyprlab.Cargo-beta.flatpakref
```

```sh
sudo dnf config-manager addrepo --from-repofile=https://cargo.hyprlab.co/rpm/cargo-beta.repo
sudo dnf install cargo-ftp-beta
```

```sh
sudo curl -fsSLo /etc/apt/sources.list.d/cargo-beta.sources https://cargo.hyprlab.co/deb/cargo-beta.sources
sudo apt update
sudo apt install cargo-ftp-beta
```

The beta AppImages are under [Beta](https://cargo.hyprlab.co/#beta) on the
site.

## From source

A build from source ([BUILDING.md](BUILDING.md)) installs for the current
user with:

```sh
cargo build --release
./install.sh
```

`install.sh` copies the binary, the launcher, the icons and the app's
metadata under `~/.local` (or the prefix given as its first argument, with
`sudo` for a system-wide one). `./uninstall.sh` with the same prefix removes
them again.

## Where things are kept

Settings are kept in `~/.config/cargo-ftp`, trusted keys and certificates in
`~/.local/share/cargo-ftp`, and passwords in the desktop keyring. In Flatpak
these are under `~/.var/app/co.hyprlab.Cargo`, which the beta uses too.
