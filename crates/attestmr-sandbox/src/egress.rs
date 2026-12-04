//! Allow-listing HTTPS egress proxy for dependency-installation steps.
//!
//! The sandbox container sits on an internal network with no route out; the
//! only way out is this proxy, which accepts `CONNECT host:443` for allow-listed
//! hosts and refuses everything else, including plain HTTP and hosts that
//! resolve to private addresses (cloud metadata endpoints, the host itself).

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const MAX_HEAD: usize = 8 * 1024;

#[derive(Debug, Clone)]
pub struct EgressPolicy {
    /// Exact host names, or `*.example.com` for subdomains.
    pub allow: Vec<String>,
    pub ports: Vec<u16>,
    /// Only for tests against local servers.
    pub allow_private: bool,
}

impl EgressPolicy {
    pub fn registries(allow: Vec<String>) -> Self {
        Self {
            allow,
            ports: vec![443],
            allow_private: false,
        }
    }

    pub fn allows_host(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.allow.iter().any(|entry| {
            let entry = entry.to_ascii_lowercase();
            match entry.strip_prefix("*.") {
                Some(suffix) => host.len() > suffix.len() && host.ends_with(&format!(".{suffix}")),
                None => host == entry,
            }
        })
    }
}

/// Whether `ip` is somewhere a registry should never be: loopback, private,
/// link-local (including 169.254.169.254 metadata), CGNAT, multicast, unspecified.
pub fn is_internal(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xC0) == 64)
                // IETF protocol assignments, benchmarking, reserved (240/4).
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] & 0xFE) == 18)
                || o[0] >= 240
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_internal(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            // Addresses that carry an IPv4 address reach it through a
            // translator: NAT64 (64:ff9b::/96 and the local-use
            // 64:ff9b:1::/48), 6to4 (2002::/16) and IPv4-compatible (::/96).
            let embedded = |hi: u16, lo: u16| {
                IpAddr::V4(std::net::Ipv4Addr::new(
                    (hi >> 8) as u8,
                    hi as u8,
                    (lo >> 8) as u8,
                    lo as u8,
                ))
            };
            let nat64 = (seg[0] == 0x64 && seg[1] == 0xff9b && seg[2..6] == [0, 0, 0, 0])
                || (seg[0] == 0x64 && seg[1] == 0xff9b && seg[2] == 1);
            if nat64 && is_internal(embedded(seg[6], seg[7])) {
                return true;
            }
            if seg[0] == 0x2002 && is_internal(embedded(seg[1], seg[2])) {
                return true;
            }
            if seg[..6] == [0, 0, 0, 0, 0, 0] && !v6.is_loopback() && !v6.is_unspecified() {
                return true;
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] & 0xFE00) == 0xFC00
                || (seg[0] & 0xFFC0) == 0xFE80
                // Deprecated site-local, still routed on some networks.
                || (seg[0] & 0xFFC0) == 0xFEC0
        }
    }
}

/// Serves until the listener fails. Prints one line per decision, which ends up
/// in the container log as an audit trail.
pub async fn serve(listener: TcpListener, policy: EgressPolicy) -> std::io::Result<()> {
    let policy = Arc::new(policy);
    println!(
        "attestmr egress proxy listening on {}",
        listener.local_addr()?
    );
    loop {
        let (stream, peer) = listener.accept().await?;
        let policy = policy.clone();
        tokio::spawn(async move {
            if let Err(e) = handle(stream, &policy).await {
                println!("error peer={peer} {e}");
            }
        });
    }
}

async fn handle(mut client: TcpStream, policy: &EgressPolicy) -> std::io::Result<()> {
    let mut head = Vec::with_capacity(1024);
    let mut buf = [0u8; 1024];
    let header_end = loop {
        let n = tokio::time::timeout(Duration::from_secs(10), client.read(&mut buf))
            .await
            .map_err(|_| std::io::Error::other("timed out reading request"))??;
        if n == 0 {
            return Ok(());
        }
        head.extend_from_slice(&buf[..n]);
        if let Some(pos) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if head.len() > MAX_HEAD {
            return respond(&mut client, 431, "Request Header Fields Too Large").await;
        }
    };
    let request_line =
        String::from_utf8_lossy(&head[..head.iter().position(|&b| b == b'\r').unwrap_or(0)])
            .into_owned();
    let mut parts = request_line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));

    if !method.eq_ignore_ascii_case("CONNECT") {
        println!("deny method={method} target={target}");
        return respond(&mut client, 405, "Only HTTPS via CONNECT is allowed").await;
    }
    let Some((host, port)) = target.rsplit_once(':') else {
        return respond(&mut client, 400, "Bad Request").await;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let Ok(port) = port.parse::<u16>() else {
        return respond(&mut client, 400, "Bad Request").await;
    };
    if !policy.ports.contains(&port) || !policy.allows_host(host) {
        println!("deny host={host} port={port}");
        return respond(&mut client, 403, "Host not on the allow-list").await;
    }
    // Connect to an address we checked, not the name, so DNS can't change
    // between the check and the connection.
    let mut addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await?
        .filter(|a| policy.allow_private || !is_internal(a.ip()))
        .collect();
    if addrs.is_empty() {
        println!("deny host={host} reason=internal-address");
        return respond(&mut client, 403, "Host resolves to an internal address").await;
    }
    // Containers often have no IPv6 route even when DNS returns AAAA records
    // first, so try IPv4 first and fall through the list.
    addrs.sort_by_key(|a| a.is_ipv6());
    let mut connected = None;
    for addr in &addrs {
        if let Ok(Ok(s)) =
            tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr)).await
        {
            connected = Some((s, *addr));
            break;
        }
    }
    let Some((mut upstream, addr)) = connected else {
        println!("error host={host} port={port} reason=upstream-unreachable");
        return respond(&mut client, 502, "Bad Gateway").await;
    };
    println!("allow host={host} port={port} addr={addr}");
    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    if head.len() > header_end {
        upstream.write_all(&head[header_end..]).await?;
    }
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

async fn respond(client: &mut TcpStream, status: u16, reason: &str) -> std::io::Result<()> {
    let msg =
        format!("HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    client.write_all(msg.as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_matching() {
        let p = EgressPolicy::registries(vec!["pypi.org".into(), "*.npmjs.org".into()]);
        assert!(p.allows_host("pypi.org"));
        assert!(p.allows_host("PyPI.org."));
        assert!(!p.allows_host("evil-pypi.org"));
        assert!(!p.allows_host("pypi.org.evil.com"));
        assert!(p.allows_host("registry.npmjs.org"));
        assert!(!p.allows_host("npmjs.org"));
    }

    #[test]
    fn internal_addresses() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            // Internal IPv4 reached through IPv6 translation.
            "64:ff9b::a9fe:a9fe",
            "64:ff9b::10.0.0.1",
            "64:ff9b:1::a00:1",
            "2002:a9fe:a9fe::1",
            "2002:c0a8:0101::",
            "::10.0.0.1",
            "fec0::1",
            "198.18.0.1",
            "240.0.0.1",
            "192.0.0.8",
        ] {
            assert!(is_internal(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "151.101.0.223",
            "2a04:4e42::223",
            "64:ff9b::9765:df",
            "2002:9765:df::1",
        ] {
            assert!(!is_internal(ip.parse().unwrap()), "{ip}");
        }
    }

    async fn proxy(policy: EgressPolicy) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, policy));
        addr
    }

    async fn send(proxy: SocketAddr, request: &str) -> (TcpStream, String) {
        let mut s = TcpStream::connect(proxy).await.unwrap();
        s.write_all(request.as_bytes()).await.unwrap();
        let mut buf = vec![0u8; 256];
        let n = s.read(&mut buf).await.unwrap();
        (s, String::from_utf8_lossy(&buf[..n]).into_owned())
    }

    #[tokio::test]
    async fn tunnels_to_allowed_host() {
        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = echo.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = echo.accept().await.unwrap();
            let mut b = [0u8; 4];
            s.read_exact(&mut b).await.unwrap();
            s.write_all(&b).await.unwrap();
        });
        let addr = proxy(EgressPolicy {
            allow: vec!["localhost".into()],
            ports: vec![port],
            allow_private: true,
        })
        .await;
        let (mut s, resp) = send(
            addr,
            &format!("CONNECT localhost:{port} HTTP/1.1\r\nHost: x\r\n\r\n"),
        )
        .await;
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");
        s.write_all(b"ping").await.unwrap();
        let mut b = [0u8; 4];
        s.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"ping");
    }

    #[tokio::test]
    async fn refuses_other_hosts_ports_methods_and_internal_addresses() {
        let addr = proxy(EgressPolicy {
            allow: vec!["localhost".into()],
            ports: vec![443],
            allow_private: false,
        })
        .await;
        let (_, r) = send(addr, "CONNECT example.com:443 HTTP/1.1\r\n\r\n").await;
        assert!(r.starts_with("HTTP/1.1 403"), "{r}");
        let (_, r) = send(addr, "CONNECT localhost:22 HTTP/1.1\r\n\r\n").await;
        assert!(r.starts_with("HTTP/1.1 403"), "{r}");
        let (_, r) = send(addr, "GET http://localhost/ HTTP/1.1\r\n\r\n").await;
        assert!(r.starts_with("HTTP/1.1 405"), "{r}");
        // Allowed name, but it resolves to loopback.
        let (_, r) = send(addr, "CONNECT localhost:443 HTTP/1.1\r\n\r\n").await;
        assert!(r.starts_with("HTTP/1.1 403"), "{r}");
    }
}
