//! Addresses, pairing and LAN discovery.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use mito_proto::{DEFAULT_PORT, DISCOVERY_MAGIC, DISCOVERY_PORT, PairRequest, PairResponse};

/// Normalise `ws://host:port/…`, `http://host:port`, `host:port` or `host`
/// to `host:port`.
pub fn base_addr(s: &str) -> String {
    let s = s.trim();
    let s = ["ws://", "wss://", "http://", "https://"].iter().find_map(|p| s.strip_prefix(p)).unwrap_or(s);
    let host = s.split('/').next().unwrap_or(s);
    let has_port = if let Some(rest) = host.strip_prefix('[') {
        rest.contains("]:")
    } else {
        host.contains(':')
    };
    if has_port { host.to_string() } else { format!("{host}:{DEFAULT_PORT}") }
}

pub fn worker_url(addr: &str) -> String {
    format!("ws://{}/ws/worker", base_addr(addr))
}

/// Trade a pairing code for a token (`POST /api/pair`), over plain HTTP/1.1
/// so the worker stays small enough to build anywhere, Termux included.
pub async fn pair(addr: &str, code: &str, name: &str) -> Result<String> {
    let addr = base_addr(addr);
    let body = serde_json::to_string(&PairRequest { code: code.to_string(), client_name: Some(name.to_string()) })?;
    let req = format!(
        "POST /api/pair HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&addr))
        .await
        .context("timed out connecting")?
        .with_context(|| format!("cannot reach the coordinator at {addr}"))?;
    stream.write_all(req.as_bytes()).await?;
    let mut resp = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut resp)).await.context("timed out")??;
    let text = String::from_utf8_lossy(&resp);
    let (head, body) = text.split_once("\r\n\r\n").context("malformed response")?;
    let status = head.split_whitespace().nth(1).unwrap_or("");
    if status != "200" {
        bail!("pairing refused ({status}): {}", body.trim());
    }
    Ok(serde_json::from_str::<PairResponse>(body.trim())?.token)
}

/// `GET path` into the file `to`, over plain HTTP/1.1 like [`pair`] and
/// without holding it in memory. Returns the answer's `x-mito-commit`; when
/// there is nothing to send (204) the file is left empty.
pub async fn download(addr: &str, path: &str, token: &str, to: &std::path::Path) -> Result<Option<String>> {
    const QUIET: Duration = Duration::from_secs(120);
    let addr = base_addr(addr);
    let mut stream = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&addr))
        .await
        .context("timed out connecting")?
        .with_context(|| format!("cannot reach the coordinator at {addr}"))?;
    let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await?;
    let mut buf = vec![0u8; 64 << 10];
    let mut head = Vec::new();
    let split = loop {
        // The main machine may first have to look through a large folder.
        let n = tokio::time::timeout(QUIET, stream.read(&mut buf)).await.context("the main computer took too long to answer")??;
        if n == 0 || head.len() > 64 << 10 {
            bail!("malformed response");
        }
        head.extend_from_slice(&buf[..n]);
        if let Some(i) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
    };
    let mut body = head.split_off(split + 4);
    let head = String::from_utf8_lossy(&head).into_owned();
    let header = |k: &str| head.lines().skip(1).filter_map(|l| l.split_once(':')).find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.trim().to_string());
    let status = head.split_whitespace().nth(1).unwrap_or("").to_string();
    let size: u64 = header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut file = tokio::fs::File::create(to).await?;
    let mut got = 0u64;
    let mut said = Vec::new();
    loop {
        got += body.len() as u64;
        if status == "200" { file.write_all(&body).await? } else { said.extend_from_slice(&body) }
        if got >= size || said.len() > 64 << 10 {
            break;
        }
        let n = tokio::time::timeout(QUIET, stream.read(&mut buf)).await.context("the download stopped")??;
        if n == 0 {
            bail!("the connection closed after {got} of {size} bytes");
        }
        body = buf[..n].to_vec();
    }
    file.flush().await?;
    match status.as_str() {
        "200" | "204" => Ok(header("x-mito-commit")),
        "404" => bail!("it doesn't serve workspaces yet; update Mitochondria there"),
        _ => {
            let said = String::from_utf8_lossy(&said).into_owned();
            let why = serde_json::from_str::<serde_json::Value>(&said).ok().and_then(|v| v["error"].as_str().map(str::to_string));
            bail!("{}", why.unwrap_or_else(|| format!("it answered {status}")))
        }
    }
}

/// Wait the full `wait` for coordinator beacons on the LAN; returns `ip:port`.
/// Beacons from more than one host are an error: the user must choose.
pub async fn discover(wait: Duration) -> Result<Option<String>> {
    let sock = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, Some(socket2::Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    #[cfg(all(unix, not(target_os = "solaris")))]
    let _ = sock.set_reuse_port(true);
    sock.set_nonblocking(true)?;
    sock.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT)).into())?;
    let sock = UdpSocket::from_std(sock.into())?;
    let mut buf = [0u8; 256];
    let mut heard: Vec<(IpAddr, u16)> = Vec::new();
    let _ = tokio::time::timeout(wait, async {
        loop {
            let Ok((n, from)) = sock.recv_from(&mut buf).await else { continue };
            if let Some(port) = parse_beacon(&String::from_utf8_lossy(&buf[..n])) {
                heard.push((from.ip(), port));
            }
        }
    })
    .await;
    pick_beacon(&heard)
}

fn parse_beacon(text: &str) -> Option<u16> {
    let mut parts = text.split_whitespace();
    if parts.next() != Some(DISCOVERY_MAGIC) {
        return None;
    }
    parts.next().and_then(|p| p.parse::<u16>().ok())
}

/// The one coordinator heard, or an error if several hosts answered.
fn pick_beacon(heard: &[(IpAddr, u16)]) -> Result<Option<String>> {
    let mut hosts: Vec<IpAddr> = Vec::new();
    for (ip, _) in heard {
        if !hosts.contains(ip) {
            hosts.push(*ip);
        }
    }
    match hosts.len() {
        0 => Ok(None),
        1 => Ok(Some(format!("{}:{}", heard[0].0, heard[0].1))),
        _ => {
            let list: Vec<String> = hosts.iter().map(|h| h.to_string()).collect();
            bail!("several hosts answered as coordinators ({}); pass --coordinator <host:port> to choose", list.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_addresses() {
        assert_eq!(base_addr("ws://10.0.0.2:7070/ws/worker"), "10.0.0.2:7070");
        assert_eq!(base_addr("http://box:9000"), "box:9000");
        assert_eq!(base_addr("box"), "box:7070");
        assert_eq!(base_addr("[::1]:8080"), "[::1]:8080");
        assert_eq!(base_addr("[::1]"), "[::1]:7070");
        assert_eq!(worker_url("100.64.0.3"), "ws://100.64.0.3:7070/ws/worker");
    }

    #[test]
    fn beacons() {
        assert_eq!(parse_beacon("MITO1 7070 home"), Some(7070));
        assert_eq!(parse_beacon("NOPE 7070"), None);
        assert_eq!(parse_beacon("MITO1 x"), None);
        let a: IpAddr = "10.0.0.2".parse().unwrap();
        let b: IpAddr = "10.0.0.9".parse().unwrap();
        assert_eq!(pick_beacon(&[]).unwrap(), None);
        assert_eq!(pick_beacon(&[(a, 7070), (a, 7070)]).unwrap(), Some("10.0.0.2:7070".into()));
        let e = pick_beacon(&[(a, 7070), (b, 7070)]).unwrap_err().to_string();
        assert!(e.contains("10.0.0.2") && e.contains("10.0.0.9") && e.contains("--coordinator"));
    }
}
