//! Client side of the yggappd control socket: one JSON line each way.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const DEFAULT_SOCKET: &str = "/run/yggapp/yggappd.sock";

pub fn socket_path() -> String {
    std::env::var("YGGAPP_SOCKET").unwrap_or_else(|_| DEFAULT_SOCKET.into())
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Request {
    Status,
    /// Status plus the sorted name table keys.
    #[allow(dead_code)]
    Hosts,
    Connect,
    Disconnect,
    SetAutoConnect { value: bool },
    AddPeer { uri: String },
    RemovePeer { uri: String },
    RetryPeers,
    SetHosts { hosts: BTreeMap<String, String> },
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Status {
    pub state: String,
    pub auto_connect: bool,
    /// Configured peer URIs.
    pub peers: Vec<String>,
    /// Last known address while disconnected.
    pub address: String,
    pub subnet: String,
    pub public_key: String,
    /// Peers as the running node sees them.
    pub live: Vec<PeerStatus>,
    pub dns_address: String,
    pub split_dns_error: Option<String>,
    pub host_count: usize,
    pub host_names: Vec<String>,
    /// Unix seconds; 0 = never.
    pub hosts_updated: i64,
    pub routing_entries: usize,
    pub version: String,
    pub error: Option<String>,
}

impl Status {
    pub fn connected(&self) -> bool {
        self.state == "connected"
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PeerStatus {
    pub uri: String,
    pub up: bool,
    pub inbound: bool,
    pub address: String,
    pub public_key: String,
    pub latency_ms: f64,
    pub uptime_s: f64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub last_error: Option<String>,
}

impl PeerStatus {
    pub fn id(&self) -> &str {
        if self.uri.is_empty() { &self.public_key } else { &self.uri }
    }
}

/// Sends one request and waits for the status reply. Blocking.
pub fn call(request: &Request) -> Result<Status, String> {
    let path = socket_path();
    let mut stream = UnixStream::connect(&path).map_err(|e| e.to_string())?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut line = serde_json::to_string(request).map_err(|e| e.to_string())?;
    line.push('\n');
    stream.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).map_err(|e| e.to_string())?;
    serde_json::from_str(&reply).map_err(|e| format!("bad reply from yggappd: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_match_the_daemon_wire_format() {
        let json = |r: &Request| serde_json::to_string(r).unwrap();
        assert_eq!(json(&Request::Status), r#"{"op":"status"}"#);
        assert_eq!(json(&Request::RetryPeers), r#"{"op":"retryPeers"}"#);
        assert_eq!(json(&Request::SetAutoConnect { value: true }), r#"{"op":"setAutoConnect","value":true}"#);
        assert_eq!(json(&Request::AddPeer { uri: "tls://h:1".into() }), r#"{"op":"addPeer","uri":"tls://h:1"}"#);
        let hosts = BTreeMap::from([("forum.ygg".to_string(), "21a::1".to_string())]);
        assert_eq!(json(&Request::SetHosts { hosts }), r#"{"op":"setHosts","hosts":{"forum.ygg":"21a::1"}}"#);
    }

    #[test]
    fn decodes_a_daemon_status() {
        let s: Status = serde_json::from_str(
            r#"{"state":"connected","autoConnect":true,"peers":["tls://h:1"],"address":"200::1",
                "subnet":"300::/64","publicKey":"ab","interface":"ygg0",
                "live":[{"uri":"tls://h:1","up":true,"inbound":false,"address":"200::2","publicKey":"cd",
                         "latencyMs":44.7,"uptimeS":6,"rxBytes":10,"txBytes":20}],
                "dnsAddress":"300::53","hostCount":41,"hostsUpdated":1793653203,"routingEntries":7,"version":"0.5.15"}"#,
        )
        .unwrap();
        assert!(s.connected());
        assert_eq!(s.live[0].latency_ms, 44.7);
        assert_eq!(s.live[0].last_error, None);
        assert_eq!((s.host_count, s.routing_entries, s.split_dns_error), (41, 7, None));
    }
}
