// SPDX-License-Identifier: Apache-2.0
//! Host networking facts.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};

/// The source address the kernel would use to reach the default route.
///
/// Uses an unconnected-UDP trick: `connect` on a UDP socket only selects a
/// route, it sends no packet. Tries IPv4 first, then IPv6. Fails cleanly
/// when the host has no default route.
pub fn default_route_address() -> std::io::Result<IpAddr> {
    // RFC 5737 / RFC 3849 documentation addresses: routable-looking, never used.
    let probes = [
        (
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)),
        ),
        (
            IpAddr::V6(Ipv6Addr::UNSPECIFIED),
            IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1)),
        ),
    ];
    let mut last = std::io::Error::other("no default route");
    for (bind, probe) in probes {
        let attempt = UdpSocket::bind(SocketAddr::new(bind, 0))
            .and_then(|s| s.connect(SocketAddr::new(probe, 9)).map(|()| s))
            .and_then(|s| s.local_addr());
        match attempt {
            Ok(addr) if !addr.ip().is_unspecified() => return Ok(addr.ip()),
            Ok(_) => {}
            Err(e) => last = e,
        }
    }
    Err(last)
}
