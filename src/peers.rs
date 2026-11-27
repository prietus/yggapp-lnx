//! Public peer list from publicpeers.neilalexander.dev (built from the
//! yggdrasil-network/public-peers repo and health-checked by its monitor).

use std::collections::HashMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use serde::Deserialize;

pub const LIST_URL: &str = "https://publicpeers.neilalexander.dev/publicnodes.json";

#[derive(Debug, Clone, PartialEq)]
pub struct PublicPeer {
    pub uri: String,
    pub country: String,
    pub up: bool,
    /// Measured by the list's monitor, not from this device.
    pub response_ms: Option<u32>,
    pub last_seen: Option<f64>,
}

impl PublicPeer {
    fn url(&self) -> Option<url::Url> {
        url::Url::parse(&self.uri).ok()
    }

    pub fn scheme(&self) -> String {
        self.url().map_or_else(|| "?".into(), |u| u.scheme().to_string())
    }

    /// Host without the brackets of an IPv6 literal.
    pub fn host(&self) -> Option<String> {
        self.url()?.host_str().map(|h| h.trim_matches(|c| c == '[' || c == ']').to_string())
    }

    pub fn port(&self) -> Option<u16> {
        self.url()?.port()
    }

    /// TCP-based transports we can time with a plain TCP connect.
    pub fn is_tcp(&self) -> bool {
        matches!(self.scheme().as_str(), "tcp" | "tls" | "ws" | "wss")
    }
}

#[derive(Deserialize)]
struct Entry {
    up: Option<bool>,
    response_ms: Option<u32>,
    last_seen: Option<f64>,
}

/// Blocking.
pub fn fetch() -> Result<Vec<PublicPeer>, String> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build();
    let body = agent.get(LIST_URL).call().map_err(|e| e.to_string())?.into_string().map_err(|e| e.to_string())?;
    parse(&body)
}

pub fn parse(json: &str) -> Result<Vec<PublicPeer>, String> {
    let raw: HashMap<String, HashMap<String, Entry>> = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for (file, peers) in raw {
        let country = country_name(&file);
        for (uri, e) in peers {
            out.push(PublicPeer {
                uri,
                country: country.clone(),
                up: e.up.unwrap_or(false),
                response_ms: e.response_ms,
                last_seen: e.last_seen,
            });
        }
    }
    Ok(out)
}

/// "united-kingdom.md" -> "United Kingdom"
pub fn country_name(file: &str) -> String {
    file.replace(".md", "")
        .split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The user's region in English ("Spain"), from the locale, to preselect a country.
pub fn device_country() -> Option<&'static str> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))?;
    country_for_locale(&locale)
}

/// "es_ES.UTF-8" -> "Spain"
pub fn country_for_locale(locale: &str) -> Option<&'static str> {
    let region = locale.split(['.', '@']).next()?.split('_').nth(1)?.to_uppercase();
    REGIONS.iter().find(|(code, _)| *code == region).map(|(_, name)| *name)
}

/// Region codes for the countries that appear in the public peer list.
const REGIONS: &[(&str, &str)] = &[
    ("AM", "Armenia"), ("AR", "Argentina"), ("AT", "Austria"), ("AU", "Australia"), ("BE", "Belgium"),
    ("BG", "Bulgaria"), ("BR", "Brazil"), ("BY", "Belarus"), ("CA", "Canada"), ("CH", "Switzerland"),
    ("CL", "Chile"), ("CN", "China"), ("CO", "Colombia"), ("CZ", "Czechia"), ("DE", "Germany"),
    ("DK", "Denmark"), ("EE", "Estonia"), ("ES", "Spain"), ("FI", "Finland"), ("FR", "France"),
    ("GB", "United Kingdom"), ("GR", "Greece"), ("HK", "Hong Kong"), ("HR", "Croatia"), ("HU", "Hungary"),
    ("ID", "Indonesia"), ("IE", "Ireland"), ("IL", "Israel"), ("IN", "India"), ("IS", "Iceland"),
    ("IT", "Italy"), ("JP", "Japan"), ("KR", "South Korea"), ("KZ", "Kazakhstan"), ("LT", "Lithuania"),
    ("LU", "Luxembourg"), ("LV", "Latvia"), ("MD", "Moldova"), ("MX", "Mexico"), ("NL", "Netherlands"),
    ("NO", "Norway"), ("NZ", "New Zealand"), ("PH", "Philippines"), ("PL", "Poland"), ("PT", "Portugal"),
    ("RO", "Romania"), ("RS", "Serbia"), ("RU", "Russia"), ("SA", "Saudi Arabia"), ("SE", "Sweden"),
    ("SG", "Singapore"), ("SI", "Slovenia"), ("SK", "Slovakia"), ("TH", "Thailand"), ("TR", "Turkey"),
    ("TW", "Taiwan"), ("UA", "Ukraine"), ("US", "United States"), ("VN", "Vietnam"), ("ZA", "South Africa"),
];

/// Time to open a TCP connection to the peer from this device, in ms
/// (name lookup included). Blocking; `None` means unreachable.
pub fn measure(peer: &PublicPeer, timeout: Duration) -> Option<u32> {
    if !peer.is_tcp() {
        return None;
    }
    let (host, port) = (peer.host()?, peer.port()?);
    let start = Instant::now();
    let addr = (host.as_str(), port).to_socket_addrs().ok()?.next()?;
    let left = timeout.checked_sub(start.elapsed())?;
    TcpStream::connect_timeout(&addr, left).ok()?;
    Some(start.elapsed().as_millis() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<PublicPeer> {
        parse(include_str!("../tests/fixtures/publicnodes.json")).unwrap()
    }

    #[test]
    fn parses_peer_list() {
        let peers = fixture();
        assert_eq!(peers.len(), 5);
        assert_eq!(peers.iter().filter(|p| p.up).count(), 4);
        let mut countries: Vec<_> = peers.iter().map(|p| p.country.as_str()).collect();
        countries.sort();
        countries.dedup();
        assert_eq!(countries, ["Armenia", "France", "United Kingdom"]);

        let tls = peers.iter().find(|p| p.uri == "tls://51.15.204.214:54321").unwrap();
        assert_eq!(tls.response_ms, Some(30));
        assert_eq!(tls.host().as_deref(), Some("51.15.204.214"));
        assert_eq!(tls.port(), Some(54321));
        assert!(tls.last_seen.is_some());

        let down = peers.iter().find(|p| p.country == "Armenia").unwrap();
        assert!(!down.up);
        assert_eq!((down.response_ms, down.last_seen), (None, None));
    }

    #[test]
    fn only_tcp_transports_are_measurable() {
        for p in fixture() {
            assert_eq!(p.is_tcp(), matches!(p.scheme().as_str(), "tls" | "tcp"), "{}", p.uri);
        }
        assert!(fixture().iter().any(|p| p.scheme() == "quic"));
    }

    #[test]
    fn key_query_does_not_break_host_parsing() {
        let peers = fixture();
        let uk = peers.iter().find(|p| p.country == "United Kingdom").unwrap();
        assert_eq!(uk.host().as_deref(), Some("uk.example.org"));
        assert_eq!(uk.port(), Some(443));
    }

    #[test]
    fn ipv6_literal_hosts_lose_their_brackets() {
        let p = PublicPeer { uri: "tls://[2a03:4000::1]:9443?key=ab".into(), country: String::new(), up: true, response_ms: None, last_seen: None };
        assert_eq!(p.host().as_deref(), Some("2a03:4000::1"));
        assert_eq!(p.port(), Some(9443));
    }

    #[test]
    fn country_names() {
        assert_eq!(country_name("united-kingdom.md"), "United Kingdom");
        assert_eq!(country_name("spain.md"), "Spain");
        assert_eq!(country_name("hong_kong.md"), "Hong Kong");
    }

    #[test]
    fn country_from_locale() {
        assert_eq!(country_for_locale("es_ES.UTF-8"), Some("Spain"));
        assert_eq!(country_for_locale("en_GB"), Some("United Kingdom"));
        assert_eq!(country_for_locale("C"), None);
    }
}
