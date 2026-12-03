//! Data connections: passive (EPSV, then PASV) and active (EPRT or PORT),
//! and the TLS they get under FTPS.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};

use super::control::{connect_tcp, Control, Stream, TlsCtx};
use crate::i18n::{i18n, i18n_f};
use crate::remote::{Error, Result};

/// A data connection that is set up but not yet carrying anything: the
/// transfer command goes out between this and [`Pending::open`].
pub enum Pending {
    Passive(TcpStream),
    Active(TcpListener),
}

impl Pending {
    /// The connection itself, once the server has accepted the transfer
    /// command: accepted (active), then wrapped in TLS when `tls` is set.
    pub async fn open(self, tls: Option<&TlsCtx>, timeout: Duration) -> Result<Stream> {
        let tcp = match self {
            Pending::Passive(s) => s,
            Pending::Active(listener) => match tokio::time::timeout(timeout, listener.accept()).await {
                Err(_) => {
                    return Err(Error::connection(i18n(
                        "The server did not open the data connection. A firewall may be blocking active mode; try passive mode.",
                    )))
                }
                Ok(Err(e)) => return Err(Error::io(e)),
                Ok(Ok((s, _))) => s,
            },
        };
        match tls {
            None => Ok(Stream::Tcp(tcp)),
            Some(ctx) => {
                let s = Stream::Tls(Box::new(ctx.handshake(tcp, timeout).await?));
                tracing::debug!(
                    "FTP data connection: {}, resumed: {}",
                    s.tls_summary().unwrap_or_default(),
                    s.tls_resumed()
                );
                Ok(s)
            }
        }
    }
}

/// Ask for a passive data connection and connect to it. `epsv` is cleared
/// for good once the server turns EPSV down.
pub async fn passive(ctl: &mut Control, epsv: &mut bool) -> Result<Pending> {
    let peer = ctl.peer.ip();
    let target = if *epsv || peer.is_ipv6() {
        let r = ctl.cmd("EPSV").await?;
        if r.code == 229 {
            let port = parse_epsv(&r.text()).ok_or_else(|| {
                Error::protocol(i18n_f(
                    "The server's EPSV reply could not be read: {reply}",
                    &[("reply", &r.text())],
                ))
            })?;
            Some(SocketAddr::new(peer, port))
        } else if r.class() == 5 && peer.is_ipv4() {
            *epsv = false;
            ctl.console
                .info(i18n("The server does not support EPSV; using PASV instead"));
            None
        } else {
            return Err(r.error());
        }
    } else {
        None
    };
    let target = match target {
        Some(t) => t,
        None => {
            let r = ctl.cmd("PASV").await?;
            if r.code != 227 {
                return Err(r.error());
            }
            let addr = parse_pasv(&r.text()).ok_or_else(|| {
                Error::protocol(i18n_f(
                    "The server's PASV reply could not be read: {reply}",
                    &[("reply", &r.text())],
                ))
            })?;
            let ip = pasv_ip(*addr.ip(), peer);
            if ip != IpAddr::V4(*addr.ip()) {
                ctl.console.info(i18n_f(
                    "The server gave an unroutable address ({address}) for the data connection; using the server's address {server} instead",
                    &[("address", &addr.ip().to_string()), ("server", &ip.to_string())],
                ));
            }
            SocketAddr::new(ip, addr.port())
        }
    };
    let tcp = connect_tcp(&target.ip().to_string(), target.port(), ctl.timeout).await?;
    Ok(Pending::Passive(tcp))
}

/// Listen on the control connection's own address and tell the server
/// where (EPRT for IPv6, PORT for IPv4, which every server knows).
pub async fn active(ctl: &mut Control) -> Result<Pending> {
    let local = ctl.local.ip();
    let listener = TcpListener::bind(SocketAddr::new(local, 0))
        .await
        .map_err(Error::io)?;
    let port = listener.local_addr().map_err(Error::io)?.port();
    let cmd = match local {
        IpAddr::V4(ip) => {
            let o = ip.octets();
            format!(
                "PORT {},{},{},{},{},{}",
                o[0],
                o[1],
                o[2],
                o[3],
                port >> 8,
                port & 0xff
            )
        }
        IpAddr::V6(ip) => format!("EPRT |2|{ip}|{port}|"),
    };
    ctl.ok(&cmd).await?;
    Ok(Pending::Active(listener))
}

/// The address in a 227 reply: "Entering Passive Mode (h1,h2,h3,h4,p1,p2)".
/// Some servers leave out the parentheses, so the six numbers are found
/// wherever they are.
pub fn parse_pasv(text: &str) -> Option<std::net::SocketAddrV4> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"(\d{1,3}),\s*(\d{1,3}),\s*(\d{1,3}),\s*(\d{1,3}),\s*(\d{1,3}),\s*(\d{1,3})",
        )
        .expect("the PASV pattern compiles")
    });
    let c = re.captures(text)?;
    let n: Vec<u8> = (1..=6).map(|i| c[i].parse().ok()).collect::<Option<_>>()?;
    let ip = Ipv4Addr::new(n[0], n[1], n[2], n[3]);
    Some(std::net::SocketAddrV4::new(
        ip,
        u16::from(n[4]) << 8 | u16::from(n[5]),
    ))
}

/// The port in a 229 reply: "Entering Extended Passive Mode (|||6446|)".
/// The delimiter is whatever character follows the parenthesis.
pub fn parse_epsv(text: &str) -> Option<u16> {
    let inner = &text[text.find('(')? + 1..];
    let delim = inner.chars().next()?;
    let parts: Vec<&str> = inner.split(delim).collect();
    // "", net-prt, net-addr, port, rest
    parts.get(3)?.trim().parse().ok().filter(|&p| p != 0)
}

/// Where to connect for a PASV reply. A server behind NAT often reports
/// its private address (or 0.0.0.0), which cannot be reached from here;
/// like FileZilla, use the address the control connection reached instead.
pub fn pasv_ip(given: Ipv4Addr, peer: IpAddr) -> IpAddr {
    if IpAddr::V4(given) != peer && is_unroutable(given) {
        peer
    } else {
        IpAddr::V4(given)
    }
}

fn is_unroutable(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_unspecified()
        || ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || o[0] == 0
        // Carrier-grade NAT, 100.64.0.0/10.
        || (o[0] == 100 && (64..128).contains(&o[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasv_replies() {
        let a = parse_pasv("Entering Passive Mode (192,168,1,20,195,80).").unwrap();
        assert_eq!(a.to_string(), "192.168.1.20:50000");
        let a = parse_pasv("Entering Passive Mode 10,0,0,1,4,1").unwrap();
        assert_eq!(a.to_string(), "10.0.0.1:1025");
        assert!(parse_pasv("Entering Passive Mode (300,1,1,1,1,1)").is_none());
        assert!(parse_pasv("nothing").is_none());
    }

    #[test]
    fn epsv_replies() {
        assert_eq!(
            parse_epsv("Entering Extended Passive Mode (|||6446|)"),
            Some(6446)
        );
        assert_eq!(
            parse_epsv("Entering Extended Passive Mode (!!!6446!)"),
            Some(6446)
        );
        assert_eq!(parse_epsv("Entering Extended Passive Mode"), None);
        assert_eq!(parse_epsv("(|||0|)"), None);
    }

    #[test]
    fn unroutable_pasv_addresses_use_the_peer() {
        let public: IpAddr = "203.0.113.7".parse().unwrap();
        let private: IpAddr = "192.168.1.5".parse().unwrap();
        assert_eq!(pasv_ip("10.0.0.5".parse().unwrap(), public), public);
        assert_eq!(pasv_ip("0.0.0.0".parse().unwrap(), private), private);
        assert_eq!(pasv_ip("100.64.3.1".parse().unwrap(), public), public);
        // A routable address is used as given, even if it differs.
        let other: Ipv4Addr = "198.51.100.9".parse().unwrap();
        assert_eq!(pasv_ip(other, public), IpAddr::V4(other));
        // The control connection's own address is kept.
        assert_eq!(pasv_ip("192.168.1.5".parse().unwrap(), private), private);
    }
}
