//! Exercise a backend from the command line, with the console on stderr.
//!
//!   CARGO_PROBE_SECRET=pw cargo run --example probe -- sftp://me@host:22 ls /
//!
//! The URL scheme picks the protocol: ftp, ftps (explicit), ftpsi
//! (implicit), sftp, dav, davs, s3 (user = access key id; ?region=..&path
//! for path-style). Commands: ls PATH, stat PATH, get REMOTE LOCAL [OFFSET],
//! put LOCAL REMOTE [OFFSET], mkdir PATH, rm PATH, rmdir PATH, rmr PATH,
//! mv FROM TO, chmod OCTAL PATH, touch PATH EPOCH, home.
//! CARGO_PROBE_KEY=path signs in with a key file, CARGO_PROBE_AGENT=1 with
//! the agent, CARGO_PROBE_TRUST=1 trusts unknown host keys and
//! certificates, CARGO_PROBE_NOVERIFY=1 skips certificate checks,
//! CARGO_PROBE_ACTIVE=1 uses active FTP, CARGO_PROBE_HTTP=1 reaches an S3
//! server over plain HTTP.

use std::sync::Arc;

use cargo_ftp::remote::{self, AuthMethod, ConnectSpec, Progress, Protocol};
use cargo_ftp::runtime::FixedPrompter;

#[tokio::main]
async fn main() {
    std::env::set_var("CARGO_FTP_CONSOLE_STDERR", "1");
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: probe URL [command args...]");
        std::process::exit(2);
    }
    let url = url::Url::parse(&args[0]).expect("a URL");
    let protocol = match url.scheme() {
        "ftp" => Protocol::Ftp,
        "ftps" => Protocol::Ftps,
        "ftpsi" => Protocol::FtpsImplicit,
        "sftp" => Protocol::Sftp,
        "dav" => Protocol::WebDav,
        "davs" => Protocol::WebDavs,
        "s3" => Protocol::S3,
        other => panic!("unknown scheme {other}"),
    };
    let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    let auth = if std::env::var_os("CARGO_PROBE_KEY").is_some() {
        AuthMethod::KeyFile
    } else if std::env::var_os("CARGO_PROBE_AGENT").is_some() {
        AuthMethod::Agent
    } else if url.username().is_empty() {
        AuthMethod::Anonymous
    } else {
        AuthMethod::Password
    };
    let spec = ConnectSpec {
        protocol: Some(protocol),
        // CARGO_PROBE_HTTP=1: plain HTTP to a local S3 server (the S3
        // backend's http:// escape hatch).
        host: if std::env::var_os("CARGO_PROBE_HTTP").is_some() {
            format!("http://{}", url.host_str().unwrap_or(""))
        } else {
            url.host_str().unwrap_or("").to_string()
        },
        ftp_mode: if std::env::var_os("CARGO_PROBE_ACTIVE").is_some() {
            remote::FtpMode::Active
        } else {
            remote::FtpMode::Passive
        },
        port: url.port().unwrap_or(0),
        user: percent_encoding::percent_decode_str(url.username())
            .decode_utf8_lossy()
            .into_owned(),
        auth,
        secret: std::env::var("CARGO_PROBE_SECRET").ok(),
        key_path: std::env::var("CARGO_PROBE_KEY").ok(),
        base_path: url.path().trim_end_matches('/').to_string(),
        region: query.get("region").cloned().unwrap_or_default(),
        path_style: query.contains_key("path"),
        timeout_secs: 20,
        verify_tls: std::env::var_os("CARGO_PROBE_NOVERIFY").is_none(),
        ..ConnectSpec::default()
    };
    let prompter = Arc::new(FixedPrompter {
        trust: std::env::var_os("CARGO_PROBE_TRUST").is_some(),
        secret: std::env::var("CARGO_PROBE_SECRET").ok(),
    });
    let console = cargo_ftp::console::Console::new(spec.host.clone());
    let mut b = match remote::connect(&spec, console, prompter).await {
        Ok(b) => b,
        Err(e) => {
            eprintln!("connect failed ({:?}): {}", e.kind, e);
            std::process::exit(1);
        }
    };
    let cmd: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    let progress = Progress::default();
    let result = match cmd.as_slice() {
        [] | ["home"] => b.home().await.map(|h| println!("{h}")),
        ["ls", p] => b.list(p).await.map(|list| {
            for e in list {
                println!(
                    "{}{} {:>12} {:>12} {:o} {}{}",
                    if e.is_dir { "d" } else { "-" },
                    if e.is_link { "l" } else { " " },
                    e.size.map(|s| s.to_string()).unwrap_or_default(),
                    e.modified.map(|s| s.to_string()).unwrap_or_default(),
                    e.permissions.unwrap_or(0),
                    e.name,
                    e.link_target.map(|t| format!(" -> {t}")).unwrap_or_default()
                );
            }
        }),
        ["stat", p] => b.stat(p).await.map(|e| println!("{e:?}")),
        ["get", r, l, rest @ ..] => {
            let offset: u64 = rest.first().and_then(|o| o.parse().ok()).unwrap_or(0);
            let mut f = remote::local::open_for_write(std::path::Path::new(l), offset).await.unwrap();
            b.download(r, offset, &mut f, &progress).await
        }
        ["put", l, r, rest @ ..] => {
            use tokio::io::AsyncSeekExt;
            let offset: u64 = rest.first().and_then(|o| o.parse().ok()).unwrap_or(0);
            let mut f = tokio::fs::File::open(l).await.unwrap();
            let size = f.metadata().await.unwrap().len();
            f.seek(std::io::SeekFrom::Start(offset)).await.unwrap();
            b.upload(r, offset, &mut f, size - offset, &progress).await
        }
        ["mkdir", p] => b.mkdir(p).await,
        ["rm", p] => b.remove_file(p).await,
        ["rmdir", p] => b.remove_dir(p).await,
        ["rmr", p] => remote::remove_recursive(b.as_mut(), p, true).await,
        ["mv", f, t] => b.rename(f, t).await,
        ["chmod", m, p] => b.chmod(p, u32::from_str_radix(m, 8).unwrap()).await,
        ["touch", p, t] => b.set_mtime(p, t.parse().unwrap()).await,
        other => {
            eprintln!("unknown command {other:?}");
            std::process::exit(2);
        }
    };
    eprintln!("bytes moved: {}", progress.bytes.load(std::sync::atomic::Ordering::Relaxed));
    b.disconnect().await;
    if let Err(e) = result {
        eprintln!("failed ({:?}): {}", e.kind, e);
        std::process::exit(1);
    }
}
