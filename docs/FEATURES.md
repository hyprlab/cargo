# Features

## Protocols

- FTP, with passive and active data connections, MLSD where the server has
  it and `LIST` (Unix and Windows formats) where it does not.
- FTPS, explicit (`AUTH TLS`) and implicit, with TLS session reuse on the
  data connection for servers that require it.
- SFTP, signing in with a password, a key file (passphrases included) or the
  SSH agent, with several requests in flight so transfers run at full speed.
  A key the server refuses can be installed on it with the account's password,
  as `ssh-copy-id` does, without leaving the app.
- WebDAV over HTTP or HTTPS, with Basic and Digest sign-in.
- Amazon S3 and S3-compatible storage (Backblaze B2, Cloudflare R2, Wasabi,
  DigitalOcean Spaces and self-hosted services), with Signature Version 4,
  multipart uploads for large files and the bucket's region found
  automatically.

## The window

- The site rail holds a circle per saved site in its own color (GNOME's palette
  or any other), with its
  initials, an emoji or a picture. One click connects, or shows the site when it is connected
  already. Right-click a circle to disconnect, edit, duplicate, reorder or
  remove it, open it on the left or right pane, show its lines in the
  console, or (for SFTP) open an SSH session in the terminal. Drag a circle
  to move it along the rail. Quick Connect, Transfers, Console and Settings sit in the rail
  too.
- Two panes: this computer on the left, the server on the right. Either pane
  switches between this computer and its server from its path bar, and a
  second server can take the left pane, to copy between two servers. Columns for
  name, size, kind, date and permissions; folders before files or
  among them; a filter; hidden files on or off.
- Under 720 pixels wide the window shows one pane at a time, switched from the
  header.
- The status bar names what each pane shows, this computer or the server
  and its address, with its item count and selection under that pane, and
  says what is happening: the connection, the transfers running, the last
  error.
- The console shows every command sent and every reply received, per
  connection, transfers included. See [The console](DOCUMENTATION.md#the-console).
- **Updates from the app:** the Flatpak, AppImage and RPM and DEB packages
  say when a newer version is out, with an icon in the rail. The Flatpak
  and the AppImage install it and restart. See
  [Updates](DOCUMENTATION.md#updates).

## Moving files

- Drag between the panes or onto a folder in either, drag files in from
  Files, double-click, or Ctrl+U.
- Folders move with everything in them. Several transfers run side by side.
- Between two servers, files go straight from one to the other, read and
  written at once, without a copy on this computer.
- When a file already exists: ask, replace, replace if newer, replace if
  different, resume, keep both or skip.
- Modification dates are kept where the server allows it.
- Names matching the skip patterns (`.DS_Store` and the like) are left out.
- A failed transfer can be tried again from its row.

## Working on the server

- New folder, new file, rename, delete, and permissions with an owner, group and others
  grid.
- Space previews a file in Sushi, the previewer Files uses; a file on the
  server is downloaded first.
- Open in Editor: the file opens in the default application (or a command of
  your choosing), and each save is sent back.
- Synchronize: one direction at a time, compared by date and size, by size,
  or always copied, optionally deleting what the other side lacks, with the
  list of changes shown first.

## Trust and privacy

- New SSH server keys and changed ones are shown with their fingerprint before
  anything is sent; trusted keys are kept apart from `~/.ssh/known_hosts`,
  which is read but never written.
- TLS certificates the system does not trust are shown with their fingerprint;
  a certificate trusted once is remembered for that server.
- Passwords, passphrases and secret keys live in the desktop keyring.
- The console never shows a password.

## Screenshots

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../data/repo/screenshots/synchronize-dark.png">
    <img src="../data/repo/screenshots/synchronize.png" width="900" alt="Synchronize comparing a local folder with a server folder">
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../data/repo/screenshots/site-editor-dark.png">
    <img src="../data/repo/screenshots/site-editor.png" width="900" alt="The site editor, with the site's circle at the top">
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../data/repo/screenshots/settings-dark.png">
    <img src="../data/repo/screenshots/settings.png" width="720" alt="Settings, on the General page">
  </picture>
</p>
