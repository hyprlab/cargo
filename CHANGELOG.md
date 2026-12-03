# Changelog

## 0.1.0

The first release.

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
