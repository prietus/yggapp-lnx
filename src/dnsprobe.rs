//! Sends a raw AAAA query over UDP straight to one resolver (through the
//! tunnel), bypassing the system resolver. Used to tell "resolver dead" from
//! "split DNS not applied".

use std::net::{Ipv6Addr, SocketAddrV6, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Answer { address: String, ms: u64 },
    /// The server replied, but with no AAAA (e.g. NXDOMAIN = 3).
    NoAnswer { rcode: u8, ms: u64 },
    Timeout,
    Failed(String),
}

impl Outcome {
    pub fn summary(&self) -> String {
        match self {
            Outcome::Answer { address, ms } => format!("{address} · {ms} ms"),
            Outcome::NoAnswer { rcode, ms } => format!("replied rcode {rcode} · {ms} ms"),
            Outcome::Timeout => "no reply (timeout)".into(),
            Outcome::Failed(msg) => msg.clone(),
        }
    }

    pub fn reachable(&self) -> bool {
        matches!(self, Outcome::Answer { .. } | Outcome::NoAnswer { .. })
    }
}

/// Blocking; gives up after `timeout`.
pub fn query(server: &str, name: &str, timeout: Duration) -> Outcome {
    let Ok(host) = server.parse::<Ipv6Addr>() else { return Outcome::Failed("bad address".into()) };
    let id = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0x5347, |d| d.subsec_nanos() as u16);
    let run = || -> std::io::Result<Outcome> {
        let socket = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))?;
        socket.connect(SocketAddrV6::new(host, 53, 0, 0))?;
        socket.set_read_timeout(Some(timeout))?;
        let start = Instant::now();
        socket.send(&build_query(id, name))?;
        let mut buf = [0u8; 1500];
        let n = socket.recv(&mut buf)?;
        Ok(parse(&buf[..n], id, start.elapsed().as_millis() as u64))
    };
    match run() {
        Ok(outcome) => outcome,
        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Outcome::Timeout,
        Err(e) => Outcome::Failed(e.to_string()),
    }
}

/// Resolves through the system resolver (glibc → systemd-resolved), which
/// proves split DNS is applied. Blocking.
pub fn resolve_system(name: &str) -> Result<String, String> {
    let addrs = (name, 0).to_socket_addrs().map_err(|e| e.to_string())?;
    addrs
        .filter_map(|a| match a.ip() {
            std::net::IpAddr::V6(ip) => Some(ip.to_string()),
            _ => None,
        })
        .next()
        .ok_or_else(|| "no IPv6 address".to_string())
}

// --- Wire format

pub fn build_query(id: u16, name: &str) -> Vec<u8> {
    let mut d = id.to_be_bytes().to_vec();
    d.extend([
        0x01, 0x00, // RD
        0x00, 0x01, // QDCOUNT
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]);
    for label in name.split('.').filter(|l| !l.is_empty()) {
        d.push(label.len() as u8);
        d.extend(label.bytes());
    }
    d.push(0);
    d.extend([0x00, 0x1C, 0x00, 0x01]); // AAAA, IN
    d
}

pub fn parse(b: &[u8], id: u16, ms: u64) -> Outcome {
    let malformed = || Outcome::Failed("malformed reply".into());
    if b.len() < 12 || u16::from_be_bytes([b[0], b[1]]) != id {
        return malformed();
    }
    let rcode = b[3] & 0x0F;
    let qd = u16::from_be_bytes([b[4], b[5]]);
    let an = u16::from_be_bytes([b[6], b[7]]);
    let mut i = 12;

    fn skip_name(b: &[u8], i: &mut usize) -> bool {
        while *i < b.len() {
            let len = b[*i];
            if len == 0 {
                *i += 1;
                return true;
            }
            if len & 0xC0 == 0xC0 {
                *i += 2;
                return true;
            }
            *i += len as usize + 1;
        }
        false
    }

    for _ in 0..qd {
        if !skip_name(b, &mut i) {
            return malformed();
        }
        i += 4;
    }
    for _ in 0..an {
        if !skip_name(b, &mut i) || i + 10 > b.len() {
            break;
        }
        let rtype = u16::from_be_bytes([b[i], b[i + 1]]);
        let rdlen = u16::from_be_bytes([b[i + 8], b[i + 9]]) as usize;
        i += 10;
        if i + rdlen > b.len() {
            break;
        }
        if rtype == 28 && rdlen == 16 {
            let octets: [u8; 16] = b[i..i + 16].try_into().unwrap();
            return Outcome::Answer { address: Ipv6Addr::from(octets).to_string(), ms };
        }
        i += rdlen;
    }
    Outcome::NoAnswer { rcode, ms }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_wire_format() {
        let q = build_query(0xBEEF, "forum.ygg");
        assert_eq!(q[0..4], [0xBE, 0xEF, 0x01, 0x00]); // ID, RD
        assert_eq!(q[4..6], [0x00, 0x01]); // QDCOUNT
        let mut want = vec![5];
        want.extend(b"forum");
        want.push(3);
        want.extend(b"ygg");
        want.extend([0, 0x00, 0x1C, 0x00, 0x01]); // QNAME end, AAAA, IN
        assert_eq!(q[12..], want);
    }

    #[test]
    fn parses_aaaa_answer_with_compressed_name() {
        let mut reply = build_query(0xBEEF, "forum.ygg");
        (reply[2], reply[3], reply[7]) = (0x81, 0x80, 1); // QR|RD, RA, ANCOUNT=1
        reply.extend([0xC0, 0x0C, 0x00, 0x1C, 0x00, 0x01, 0, 0, 0, 60, 0x00, 0x10]);
        reply.extend([0x02, 0x1a, 0x34, 0xaa, 0xc7, 0x82, 0x3a, 0xd2, 0x1b, 0xf8, 0x73, 0xf8, 0x01, 0x41, 0x66, 0xe8]);
        assert_eq!(
            parse(&reply, 0xBEEF, 7),
            Outcome::Answer { address: "21a:34aa:c782:3ad2:1bf8:73f8:141:66e8".into(), ms: 7 }
        );
    }

    #[test]
    fn nxdomain_and_mismatched_id() {
        let mut reply = build_query(1, "nope.ygg");
        (reply[2], reply[3]) = (0x81, 0x83); // RCODE 3
        assert_eq!(parse(&reply, 1, 2), Outcome::NoAnswer { rcode: 3, ms: 2 });
        assert_eq!(parse(&reply, 2, 2), Outcome::Failed("malformed reply".into()));
        assert_eq!(parse(&[0x00], 1, 2), Outcome::Failed("malformed reply".into()));
    }
}
