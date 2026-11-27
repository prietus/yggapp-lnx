//! Builds the ALFIS name table from the Yggdrasil Web directory HTML.

use std::collections::BTreeMap;
use std::net::Ipv6Addr;
use std::time::Duration;

/// ALFIS (blockchain DNS) zones; must match the daemon's split-DNS list.
pub const ZONES: [&str; 10] = ["ygg", "anon", "btn", "conf", "index", "merch", "mirror", "mob", "screen", "srv"];

/// Yggdrasil Web directory; its "Domain name (ALFIS)" column seeds the name table.
pub const DIRECTORY_URL: &str = "http://[21e:a51c:885b:7db0:166e:927:98cd:d186]/";

/// Re-download the directory when the table is older than this.
pub const REFRESH_INTERVAL_S: i64 = 24 * 3600;

/// Known name from the directory, used by the DNS test.
pub const TEST_NAME: &str = "forum.ygg";

#[derive(Debug, PartialEq)]
pub struct Parsed {
    pub hosts: BTreeMap<String, String>,
    pub rows: usize,
}

/// Downloads the directory (over the tunnel) and parses it. Blocking.
pub fn fetch() -> Result<Parsed, String> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).build();
    let html = match agent.get(DIRECTORY_URL).call() {
        Ok(resp) => resp.into_string().map_err(|e| e.to_string())?,
        Err(ureq::Error::Status(code, _)) => return Err(format!("Directory returned HTTP {code}")),
        Err(e) => return Err(e.to_string()),
    };
    let parsed = parse(&html);
    if parsed.hosts.is_empty() {
        return Err("No ALFIS names found in the directory".into());
    }
    Ok(parsed)
}

/// Each `<tr>` gives one address (first bracketed 200::/7 IPv6) and the names
/// from a cell whose whole text is ALFIS domains. First row wins on duplicates.
pub fn parse(html: &str) -> Parsed {
    let mut hosts = BTreeMap::new();
    let mut rows = 0;
    for row in html.split("<tr").skip(1) {
        let row = row.split("</tr>").next().unwrap_or(row);
        let Some(address) = first_ygg_address(row) else { continue };
        rows += 1;
        for cell in row.split("<td").skip(1) {
            for name in domains_in_cell(cell) {
                hosts.entry(name).or_insert_with(|| address.clone());
            }
        }
    }
    Parsed { hosts, rows }
}

/// First `[…]` that is an IPv6 address inside 200::/7, lower-cased.
pub fn first_ygg_address(s: &str) -> Option<String> {
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        rest = &rest[open + 1..];
        let len = rest.find(|c: char| !(c.is_ascii_hexdigit() || c == ':')).unwrap_or(rest.len());
        if (2..=39).contains(&len) && rest[len..].starts_with(']') {
            let candidate = &rest[..len];
            if candidate.parse::<Ipv6Addr>().is_ok_and(|a| a.octets()[0] & 0xFE == 0x02) {
                return Some(candidate.to_lowercase());
            }
        }
    }
    None
}

/// Returns the cell's names only if *every* token is an ALFIS domain, so a
/// name mentioned inside a description sentence is not picked up.
pub fn domains_in_cell(cell: &str) -> Vec<String> {
    // Drop the rest of the opening <td ...> tag, then all tags and entities.
    let Some(gt) = cell.find('>') else { return vec![] };
    let mut text = String::new();
    let mut in_tag = false;
    for c in cell[gt + 1..].chars() {
        match c {
            '<' => {
                in_tag = true;
                text.push(' ');
            }
            '>' if in_tag => in_tag = false,
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    let text = text.replace("&nbsp;", " ");
    let tokens: Vec<String> = text
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .map(|t| t.to_lowercase().trim_matches('.').to_string())
        .collect();
    if !tokens.is_empty() && tokens.iter().all(|t| is_alfis_domain(t)) { tokens } else { vec![] }
}

/// `label(.label)*.zone`, labels alphanumeric with inner hyphens.
fn is_alfis_domain(name: &str) -> bool {
    let labels: Vec<&str> = name.split('.').collect();
    let Some((zone, rest)) = labels.split_last() else { return false };
    let label_ok = |l: &&str| {
        let b = l.as_bytes();
        !b.is_empty()
            && b[0].is_ascii_alphanumeric()
            && b[b.len() - 1].is_ascii_alphanumeric()
            && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
    };
    !rest.is_empty() && ZONES.contains(zone) && rest.iter().all(label_ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_names_from_directory_fixture() {
        let result = parse(include_str!("../tests/fixtures/directory.html"));
        let want: BTreeMap<String, String> = [
            ("acetone.ygg", "324:71e:281a:9ed3::ace"),
            ("forum.ygg", "21a:34aa:c782:3ad2:1bf8:73f8:141:66e8"),
            ("map.mc.ygg", "201:92e3:d9df:4932:ca24:586a:4475:6e8b"),
            ("fb.ygg", "316:a486:ec13:8e37:be24:11ff:fe1c:bea3"),
            ("searx.odmincheg.ygg", "300:ffb4:8643:34d8::f1fa:0"),
            ("speedtest.odmincheg.ygg", "300:ffb4:8643:34d8::f1fa:1"),
            ("a.ygg", "203:75b7:45af:ecca:d641:cd42:38dc:4788"),
            ("b.anon", "203:75b7:45af:ecca:d641:cd42:38dc:4788"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        assert_eq!(result.hosts, want);
        // Every row with a 200::/7 address counts, with or without a name.
        assert_eq!(result.rows, 10);
    }

    #[test]
    fn domain_mentioned_in_description_is_ignored() {
        // "mc.ygg" appears only inside a description sentence.
        assert!(domains_in_cell(r#">Minecraft server map "mc.ygg"</td>"#).is_empty());
        assert_eq!(domains_in_cell(">map.mc.ygg</td>"), ["map.mc.ygg"]);
    }

    #[test]
    fn cell_with_mixed_tokens_is_rejected() {
        assert!(domains_in_cell(">forum.ygg and more</td>").is_empty());
        assert!(domains_in_cell(">example.org</td>").is_empty());
        assert!(domains_in_cell(">-bad.ygg</td>").is_empty());
        assert!(domains_in_cell(">ygg</td>").is_empty());
    }

    #[test]
    fn only_yggdrasil_addresses_are_accepted() {
        assert_eq!(first_ygg_address("http://[2001:db8::1]/"), None);
        assert_eq!(first_ygg_address("http://[fe80::1]/"), None);
        assert_eq!(first_ygg_address("x [2001:db8::1] y [3FF:1::2]").as_deref(), Some("3ff:1::2"));
    }
}
