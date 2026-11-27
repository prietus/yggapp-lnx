//! A few well-known Yggdrasil sites, to check from the app that the network
//! is really reachable: each row shows a live connect time and opens the site
//! in the browser.

use std::net::{Ipv6Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

pub struct Site {
    pub title: &'static str,
    /// ALFIS name, when the site has one. Opening by name also exercises DNS.
    pub name: Option<&'static str>,
    pub address: &'static str,
}

/// Taken from the Yggdrasil Web directory (2026-11-27).
pub const SITES: [Site; 6] = [
    Site { title: "Speed test (LibreSpeed)", name: Some("speedtest.odmincheg.ygg"), address: "300:ffb4:8643:34d8::f1fa:1" },
    Site { title: "IP and open port checker", name: Some("2ip.ygg"), address: "200:56bd:a9e9:c1fa:8f99:1d3c:3c84:6507" },
    Site { title: "Web directory", name: None, address: "21e:a51c:885b:7db0:166e:927:98cd:d186" },
    Site { title: "Search (SearXNG)", name: Some("searx.odmincheg.ygg"), address: "300:ffb4:8643:34d8::f1fa:0" },
    Site { title: "Yggdrasil forum", name: Some("forum.ygg"), address: "21a:34aa:c782:3ad2:1bf8:73f8:141:66e8" },
    Site { title: "Network map", name: Some("atlas.ygg"), address: "301:be28:cf55:3c9::11" },
];

/// Re-check reachability this often while connected.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(60);

impl Site {
    pub fn url(&self) -> String {
        match self.name {
            Some(name) => format!("http://{name}/"),
            None => format!("http://[{}]/", self.address),
        }
    }

    /// What to show under the title.
    pub fn host(&self) -> &'static str {
        self.name.unwrap_or(self.address)
    }

    /// Time to open a TCP connection to the site's web server, by address
    /// (so it tests the tunnel, not DNS). Blocking; `None` = unreachable.
    pub fn probe(&self, timeout: Duration) -> Option<u32> {
        let ip: Ipv6Addr = self.address.parse().ok()?;
        let start = Instant::now();
        TcpStream::connect_timeout(&SocketAddr::from((ip, 80)), timeout).ok()?;
        Some(start.elapsed().as_millis() as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_are_inside_yggdrasil_and_names_are_alfis() {
        for site in &SITES {
            let ip: Ipv6Addr = site.address.parse().expect(site.address);
            assert_eq!(ip.octets()[0] & 0xFE, 0x02, "{} is outside 200::/7", site.address);
            if let Some(name) = site.name {
                let zone = name.rsplit('.').next().unwrap();
                assert!(crate::directory::ZONES.contains(&zone), "{name}");
            }
        }
    }

    #[test]
    fn urls() {
        assert_eq!(SITES[0].url(), "http://speedtest.odmincheg.ygg/");
        assert_eq!(SITES[2].url(), "http://[21e:a51c:885b:7db0:166e:927:98cd:d186]/");
    }
}
