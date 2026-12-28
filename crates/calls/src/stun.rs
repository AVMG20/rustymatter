//! Asks a STUN server which public address our UDP socket has (RFC 5389 binding request).
//!
//! When the call server sits behind NAT without a forwarded port, it can only reach us, and open its
//! side for our packets, if we tell it that address.

use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs};

const MAGIC: u32 = 0x2112_a442;
const HEADER: usize = 20;

/// `stun:host[:port]` → its IPv4 address. Looks up the name, so it may block.
pub fn resolve(url: &str) -> Option<SocketAddr> {
    let host = url.strip_prefix("stun:")?.split('?').next()?.trim_start_matches("//");
    let addrs = if host.contains(':') { host.to_socket_addrs() } else { (host, 3478).to_socket_addrs() };
    addrs.ok()?.find(|a| a.is_ipv4())
}

pub fn request(id: &[u8; 12]) -> [u8; HEADER] {
    let mut out = [0; HEADER];
    out[1] = 1; // binding request, no attributes
    out[4..8].copy_from_slice(&MAGIC.to_be_bytes());
    out[8..].copy_from_slice(id);
    out
}

/// Whether `packet` answers the request `id`; WebRTC's own STUN packets go to the ICE agent.
pub fn is_answer(packet: &[u8], id: &[u8; 12]) -> bool {
    packet.len() >= HEADER && packet[..2] == [1, 1] && packet[8..HEADER] == *id
}

/// Our address according to a binding response.
pub fn mapped_address(packet: &[u8]) -> Option<SocketAddr> {
    let mut rest = packet.get(HEADER..)?;
    while let [t0, t1, l0, l1, tail @ ..] = rest {
        let len = u16::from_be_bytes([*l0, *l1]) as usize;
        let value = tail.get(..len)?;
        // Family 1 = IPv4. The second type is what old servers send, without the XOR.
        if let ((0, 0x20) | (0, 1), [_, 1, p0, p1, a, b, c, d]) = ((*t0, *t1), value) {
            let mask = if *t1 == 0x20 { MAGIC } else { 0 };
            let port = u16::from_be_bytes([*p0, *p1]) ^ (mask >> 16) as u16;
            let ip = u32::from_be_bytes([*a, *b, *c, *d]) ^ mask;
            return Some(SocketAddr::from((Ipv4Addr::from(ip), port)));
        }
        rest = tail.get(len.next_multiple_of(4)..)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_answer() {
        let id = [7; 12];
        let mut p = request(&id).to_vec();
        assert!(!is_answer(&p, &id));
        p[0] = 1;
        assert!(is_answer(&p, &id) && !is_answer(&p, &[8; 12]));
        assert_eq!(mapped_address(&p), None);
        // SOFTWARE (3 bytes, padded), then XOR-MAPPED-ADDRESS from RFC 5769.
        p.extend([0x80, 0x22, 0, 3, b'a', b'b', b'c', 0]);
        p.extend([0, 0x20, 0, 8, 0, 1, 0xa1, 0x47, 0xe1, 0x12, 0xa6, 0x43]);
        assert_eq!(mapped_address(&p), Some("192.0.2.1:32853".parse().unwrap()));
        for n in 0..p.len() {
            mapped_address(&p[..n]);
        }
    }

    #[test]
    fn server_urls() {
        assert_eq!(resolve("stun:192.0.2.1"), Some("192.0.2.1:3478".parse().unwrap()));
        assert_eq!(resolve("stun:192.0.2.1:19302"), Some("192.0.2.1:19302".parse().unwrap()));
        assert_eq!(resolve("turn:192.0.2.1:3478"), None);
    }

    /// Asks Mattermost's public server: `cargo test -p rustymatter-calls -- --ignored public`.
    #[test]
    #[ignore]
    fn public_server() {
        let s = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(3))).unwrap();
        s.send_to(&request(&[9; 12]), resolve("stun:stun.global.calls.mattermost.com:3478").unwrap()).unwrap();
        let mut buf = [0; 500];
        let n = s.recv(&mut buf).unwrap();
        assert!(is_answer(&buf[..n], &[9; 12]) && mapped_address(&buf[..n]).is_some());
    }
}
