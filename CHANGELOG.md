# Changelog

## 1.4.3-beta.1

The same app as 1.4.2. It brings the beta channel up to date: everything from
1.1.1 to 1.4.2 below is new to a 1.1.0-beta.1 install.

## 1.4.2

- Fixed: the Kind column and the icons show each file's type again. With a
  recent GLib every file was listed as an empty document.

## 1.4.1

- Changed: Folders Before Files is off by default on a new install. Existing
  settings are kept.
- Fixed: dragging a file that is not selected drags that file. It dragged
  the files selected before it instead. Pressing the mouse button on a file
  outside the selection now selects it at once.

## 1.4.0

- New: each pane remembers the column its list is sorted by, and the
  direction, across launches.
- New: the right-click menu of a file or folder has New Folder, which makes
  it in the folder the pane shows.
- Fixed: the panes open at half the window each. On a slow start the left
  pane could open much narrower than the right one, and an open Transfers or
  Console drawer could lose its height.

## 1.3.0

- New: the computer button in a pane's path bar is on both panes. A pane
  showing a server switches to this computer, and back to that server while
  it stays connected; each pane remembers its own. Both panes can show this
  computer. With this computer on the right and a server on the left, a site
  picked in the rail opens on the left. Synchronize works with this computer
  on either side, and the Could Not Connect page offers Show This Computer
  in both panes. The Ctrl+[ and Ctrl+] shortcuts are named Left Pane and
  Right Pane.

## 1.2.0

- New: update alerts. The Flatpak, the AppImage and the RPM and DEB
  packages show an icon above Settings in the rail when a newer version is
  out, which opens a dialog with Update, Later and Skip This Version, and
  the main menu has Check for Updates. The Flatpak updates through the
  Flatpak portal's update monitor, and offers only the restart when GNOME
  Software installed the update already. The AppImage compares its SHA-1
  with its channel's `.zsync` header, downloads the new AppImage beside
  itself, checks it and renames it over itself. The packages read the index
  of their `cargo` dnf or apt repository and give the command that installs
  the update. Restart Now starts a helper that brings the app back once it
  has quit. Settings → General → Check for Updates turns the daily check
  off.

## 1.1.1

- Fixed: a file list column could be dragged narrower than its title,
  which then sat under the next column's title with both resize handles in
  one place. A column now stops at the width its title and sort arrow need.

## 1.1.0

The same app as 1.1.0-beta.1.

- New: drag a site's circle along the rail to reorder the sites.
- Fixed: with the window buttons on the left, they widened the rail.

## 1.1.0-beta.1

- New: drag a site's circle along the rail to reorder the sites. The other
  circles slide aside as the pointer moves, showing the order a drop will
  leave. Move Up and Move Down stay in the circle's menu.
- Fixed: with the window buttons on the left, they sat in the rail's header
  and widened the rail. They now sit in the main header on either side.

## 1.0.2

The same app as 1.0.2-beta.1.

- Fixed: the ring around Add Site in the rail still showed bright ticks at
  125% scale.

## 1.0.2-beta.1

- Fixed: the ring around Add Site in the rail still showed bright ticks at
  125% scale. GSK draws a CSS outline on a rounded box in slices, as it does
  an inset shadow, so the ring is now one cairo stroke.

## 1.0.1

The same app as 1.0.1-beta.1.

- Fixed: the ring around Add Site in the rail showed bright ticks at a
  fractional scale.
- Fixed: the app icon looked small beside other apps on the dock.

## 1.0.1-beta.1

- Fixed: the ring around Add Site in the rail showed bright ticks at its four
  compass points at a fractional scale. It is drawn as an outline now, not an
  inset shadow.
- Fixed: the app icon looked small beside other apps on the dock. The artwork
  is drawn 10% larger in every size, the beta's included.

## 1.0.0

The first stable release, the same app as 1.0.0-beta.3. It installs as
co.hyprlab.Cargo from Flatpak, `cargo-ftp` from the RPM and DEB repositories
and `Cargo-<arch>.AppImage`, for x86_64 and aarch64, beside the beta, with
which it shares sites and settings.

## 1.0.0-beta.3

- Space previews the selected file in Sushi, GNOME's previewer, over D-Bus,
  as a child of the window on Wayland. A server file is downloaded to the
  cache first through the transfer queue, and reused while it matches the
  server's size and date. Up and Down in the preview move the selection, F2
  and Delete rename and delete. The Flatpak may talk to
  org.gnome.NautilusPreviewer; the RPM and DEB recommend Sushi.
- A drag between the panes, or in from Files, lands in the folder row under
  the pointer, lit while it is, and elsewhere in the folder the pane shows.
- Fixed: the connection dot's ring showed a colored fringe.

## 1.0.0-beta.2

- Two servers at once: a site's menu in the rail opens it on the left or the
  right pane. Files copied between two servers pass through memory, read from
  one and written to the other as they arrive, with the same conflict
  questions as uploads (naming both servers) and a reconnect if either side
  drops.
- The left pane switches between this computer and its server from a button
  in its header, and each pane showing a server has its own disconnect
  button. Ctrl+D disconnects the server in the pane in focus.
- The status bar names where each pane's files are (This Computer, or the
  server's name and address) with its item count, each under its own pane.
- The pane headers run as one bar; the pane in focus takes a faint accent
  tint below its header. The lines under the headers, above the status bar
  and between the panes use the shade Hylki's dividers use, in place of
  shadows.
- Site circles take any color from a color chooser beside the GNOME palette;
  initials turn dark on a light color. The connected dot is a brighter green.
- The beta installs its own icon, the striped crate, in every size.
- Fixed: the emoji picker crashed on emoji with a skin tone slot, whose
  sequences held a zero code point.
- Fixed: at a fractional display scale a grey line showed along one edge of
  windows and popovers. While a monitor has a fractional scale, those
  backgrounds are 99.5% opaque so the compositor blends the edge, as Hylki
  does.
- The README shows the icon and screenshots.

## 1.0.0-beta.1

The first release, a beta of 1.0.0, for x86_64 and aarch64 as a Flatpak
(the separate app co.hyprlab.Cargo.Beta, sharing the stable app's sites and
settings), RPM and DEB packages (`cargo-ftp-beta`) and an AppImage, published
at https://cargo.hyprlab.co.

- Protocols: FTP with passive and active data connections, MLSD and `LIST`
  parsing (Unix and Windows formats); explicit and implicit FTPS with TLS
  session reuse on the data connection; SFTP signing in with a password,
  keyboard-interactive, a key file or the SSH agent, with pipelined reads and
  writes; WebDAV with Basic and Digest sign-in; S3 with Signature Version 4,
  multipart uploads and region discovery.
- The site rail, carried over from Hylki's account rail: a circle per saved
  site, one click to connect, connection dots, hover labels, edge markers, a
  menu per site, Quick Connect, Transfers, Console and Settings.
- Two file panes with sortable columns, folders first, a filter, hidden
  files, back and forward, a breadcrumb path bar and a location entry; one pane
  at a time in a narrow window.
- The transfer queue: whole folders, simultaneous transfers on connections of
  their own, conflict rules or a question, resume, kept modification dates,
  skip patterns, retry.
- The console: every command and reply per connection, passwords masked,
  filter by connection, copy and save.
- Synchronize, remote editing with upload on save, permissions, trusted server
  keys and certificates, passwords in the keyring.
- Settings laid out as Hylki's, with search.
- SFTP: a key the server refuses can be appended to the account's
  `~/.ssh/authorized_keys` with its password, as `ssh-copy-id` does.
- Site circles drawn once into pixels with the initials centred on their
  ink; an emoji from a picker built on demand (its memory released when it
  closes) or a picture in their place.
- An About window laid out as Hylki's, Quit in the main menu, context menus
  that scroll only past the screen's height, and Open in Files.
