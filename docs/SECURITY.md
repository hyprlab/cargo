# Security

Please report a security problem privately, through GitHub's
**Report a vulnerability** on the repository's Security tab, rather than in a
public issue. Say what an attacker could do, and how to reproduce it.

What Cargo protects:

- Passwords, key passphrases and S3 secret keys are kept in the desktop's
  keyring (the Secret Service), never in its own files, and never shown in the
  console.
- An SFTP server's key is checked against the keys trusted before, in Cargo's
  own list and in `~/.ssh/known_hosts`. A new key or a changed one is shown,
  with its fingerprint, before anything is sent.
- A TLS certificate the system does not trust is refused unless the user
  trusts it for that server, after seeing its fingerprint.
