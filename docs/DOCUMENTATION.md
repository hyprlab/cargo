# Using Cargo

## Adding a site

Click **+** in the rail (or press Ctrl+N). Pick the protocol, then fill in:

- **Server**: the host name or address. A full address such as
  `sftp://me@example.com:2222` can be pasted into Quick Connect and is taken
  apart there.
- **Port**: filled in for the protocol; change it only when the server uses
  another.
- **Sign In**: the user name, and a password, a key file or the SSH agent.
  The password is saved in the keyring. Leave it empty to be asked each time.
- **Folders**: where the server pane opens, and where this computer's pane
  goes when the site connects. Both are optional.

Under **Rail**, pick the circle's color from GNOME's palette, or any color
from the wheel at the end of the row, and an emoji or a picture to show in
place of the initials. On a light color the initials turn dark. A picture is copied into Cargo's settings folder,
cropped square, so moving or deleting the original changes nothing.

The rail keeps the sites in the order they are added, and Ctrl+1 to Ctrl+9
follow it. Drag a circle up or down the rail to move it; the other circles
slide aside to open the place it lands. **Move Up** and **Move Down** in its
menu do the same.

**Test Connection** at the foot of the editor connects with what is filled in
and says where the server starts, or why it failed.

### Amazon S3 and compatible services

Pick **Amazon S3**, then the service. The endpoint is filled in; for
Cloudflare R2 replace `ACCOUNT_ID` with yours. The user name is the access key
ID and the password the secret access key. The region is read from the
endpoint when it is left empty. Buckets show as folders at the top level.

### WebDAV

Put the path the WebDAV share lives under in **Path on the Server**, for
Nextcloud `/remote.php/dav/files/USERNAME`.

## Connecting

Click a site's circle in the rail. The dot on its corner turns amber while it
connects and green once it is connected; red means the last try failed, and
the server pane says why with a **Try Again** button. Several sites can be
connected at once: clicking another circle switches the server pane, and each
site comes back to the folder it was in.

**Quick Connect** (Ctrl+K) connects without saving a site. The connection
shows as a ring in the rail until it is closed; its menu has **Save as Site**.

### Two servers at once

Right-click a site's circle and choose **Open on Left** to show it in place of
this computer, or **Open on Right** for the server pane. With a server on each
side, files copy from one to the other the same ways they upload and
download. Each file is read from one server and written to the other at the
same time, so nothing is stored on this computer, but every byte passes
through it.

### This computer on either side

The computer button in either pane's path bar puts this computer in that
pane in place of its server; while that server stays connected, the same
button returns to it. With this computer on the right and a server on the
left, a site picked in the rail opens on the left. Synchronize needs this
computer in one pane and a connected server in the other.

Each pane showing a server has an eject button in its path bar that
disconnects that server. Ctrl+D disconnects the server in the pane in
focus.

### A key the server does not know yet

When an SFTP server refuses the site's key (a key file, or the keys in the
SSH agent) but accepts passwords, Cargo offers to install the key: type the
account's password once, and the public key is added to
`~/.ssh/authorized_keys` on the server, as `ssh-copy-id` does. The file is
only added to, never rewritten, and a missing `~/.ssh` is created with the
permissions sshd expects. The connection then signs in with the key.

### The first connection to a server

An SFTP server's key, or a TLS certificate the system does not trust, is
shown with its fingerprint before anything else is sent. Compare it with the
one the server's administrator gives you. A key that changed since the last
connection is shown as a warning. Trusted keys and certificates are listed in
**Settings → Trusted Keys**, where they can be forgotten.

## Moving files

- Drag files from one pane to the other, or in from Files. Dropped on a
  folder, they go into that folder.
- Select files and press Ctrl+U, or use the arrow button at the top left: it
  sends the selection of the pane in focus to the other pane, as an upload,
  a download or a copy between two servers.
- Double-clicking a file on the server downloads it; **Settings → General**
  can make it open in the editor instead.

Transfers go to the folder shown in the other pane, unless they were dropped
on a folder. Each transfer is a row in
**Transfers** (the arrows in the rail, or Ctrl+Shift+T), with its progress,
speed and time left. A failed or stopped transfer has a button to try again.

When a file already exists where it is going, Cargo asks, unless **Settings →
Transfers → When a File Exists** says otherwise. **Resume** carries on from
the end of the smaller file.

## Previewing a file

Select a file and press Space to see it in Sushi, the previewer Files uses.
A file on the server is downloaded first, as a row in **Transfers**. Up and
Down in the preview move to the file above or below; Space or Escape closes
it. Sushi is installed with GNOME; elsewhere it is the `sushi` package
(`gnome-sushi` on Debian and Ubuntu).

## Editing a file on the server

Right-click a file and pick **Open in Editor** (or press Ctrl+E). It is
downloaded, opened, and sent back to the server each time the editor saves
it. The status bar says when a save has gone through. The editor is the
file type's default application unless **Settings → Editing → Command** names
another, such as `gnome-text-editor`.

## Synchronize

With a local folder in the left pane and a server folder in the right, press
Ctrl+Shift+S. Choose the direction, when a file is copied, and whether items
missing from the source are deleted on the other side. **Compare** lists what
would change without changing anything; **Synchronize** then runs it as one
transfer.

## The console

**Console** in the rail (or Ctrl+Shift+C) shows every command sent and every
reply received, for every connection, transfers included. The menu above it
shows one connection at a time; **Show in Console** in a connected site's
menu in the rail opens it on that site. Lines can be copied or saved to a file.
Passwords are never shown.

## Updates

The Flatpak, the AppImage and the RPM and DEB packages from
cargo.hyprlab.co say when a newer version is out with an icon in the rail,
above Settings. No dialog opens by itself. The icon opens a dialog with
**Update**, **Later** (the icon stays) or **Skip This Version** (the icon
goes until a newer version; **Check for Updates…** still offers that one).
**Release Notes** opens the version's release page. A build from source, or
a distribution's own package, never looks.

- **Flatpak:** the Flatpak portal watches the installed app and looks at
  the repository every 30 minutes. **Update** installs the newer build, and
  **Restart Now** starts it. The first time, the desktop asks whether Cargo
  may update itself; the answer is kept under the app's permissions in
  GNOME Settings. When GNOME Software has already installed it in the
  background, the dialog only offers the restart. An update that needs a
  new permission cannot be installed this way; Software or
  `flatpak update` installs it instead. The portal reports builds, not
  version numbers, so the dialog names none.
- **AppImage:** once a day, Cargo reads the header of its channel's
  `.zsync` file, the same file AppImageUpdate reads, and compares the
  newest AppImage's SHA-1 with its own. **Update** downloads the new
  AppImage next to the old one as a hidden `.update` file, checks its length
  and SHA-1, and renames it over the old file, which needs write access to
  its folder. **Restart Now** starts it.
- **RPM and DEB:** once a day, Cargo reads the package index of the
  repository its package installed (`/etc/yum.repos.d/cargo.repo` or
  `/etc/apt/sources.list.d/cargo.sources`, the beta's `cargo-beta` ones).
  Installing needs the administrator, so the dialog gives the command to
  run (`sudo dnf upgrade --refresh cargo-ftp`, or
  `sudo apt update && sudo apt install --only-upgrade cargo-ftp`) with
  **Copy Command**. GNOME Software installs it as well.

The main menu shows **Check for Updates…** (except in the Flatpak, where the
portal reports updates on its own), and **Update Available…**,
**Installing Update…** or **Restart to Update…** while an update is pending.
The download's dialog can be hidden, and the icon brings it back. **Restart
Now** waits while transfers run. **Settings → General → Check for Updates**
turns the daily check and the icon off; **Check for Updates…** still works.

## Permissions

Right-click an item and pick **Info and Permissions** (Ctrl+I). Where the
server allows it, the read, write and run boxes change the permissions; the
octal mode is shown beside them.
