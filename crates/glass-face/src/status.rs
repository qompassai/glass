//! Observation of a Glass server pair: bounded TCP probes of the
//! rendezvous/relay ports and a read-only look at the server's
//! working directory (public key fingerprint, peer DB presence).
//!
//! Nothing here connects *through* Glass or mutates it: a probe is a
//! TCP connect with a hard deadline, and the directory reads are
//! metadata plus the public key — public by design. The private key
//! is never opened.

use std::io::Read;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use sha2::{Digest, Sha256};

/// Per-probe connect deadline. A probe is a liveness question; two
/// seconds is generous on a LAN and bounded everywhere.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Host names longer than this are refused before any DNS work.
pub const HOST_LEN_MAX: usize = 255;

/// The ports a Glass pair serves, with their roles.
pub const GLASS_PORTS: &[(u16, &str)] = &[
    (21115, "hbbs rendezvous (tcp)"),
    (21116, "hbbs rendezvous (tcp/udp signalling)"),
    (21117, "hbbr relay (tcp)"),
    (21114, "commercial API (open-source pair: closed by design)"),
];

/// One port's probe outcome.
#[derive(Debug, Clone, Serialize)]
pub struct PortProbe {
    /// TCP port probed.
    pub port: u16,
    /// Role of the port in a Glass pair.
    pub role: &'static str,
    /// True when a TCP connect completed inside the deadline.
    pub open: bool,
}

/// A validated probe target: host string checked before use.
#[derive(Debug, Clone)]
pub struct Target {
    host: String,
}

impl Target {
    /// Validate an operator-supplied host: bounded length, no
    /// whitespace or shell-significant characters, non-empty.
    pub fn new(host: &str) -> Result<Self, String> {
        if host.is_empty() || host.len() > HOST_LEN_MAX {
            return Err(format!("host must be 1..={HOST_LEN_MAX} bytes"));
        }
        if host
            .chars()
            .any(|c| c.is_whitespace() || ";&|$`\"'<>".contains(c))
        {
            return Err("host contains a forbidden character".to_string());
        }
        Ok(Target {
            host: host.to_string(),
        })
    }

    /// The host as given.
    pub fn host(&self) -> &str {
        &self.host
    }
}

/// Probe one port: connect with the deadline, then drop. The connect
/// itself is the whole observation.
pub fn probe_port(target: &Target, port: u16) -> bool {
    let addr = format!("{}:{port}", target.host());
    let mut resolved = match addr.to_socket_addrs() {
        Ok(iter) => iter,
        Err(_) => return false,
    };
    match resolved.next() {
        Some(sock) => TcpStream::connect_timeout(&sock, PROBE_TIMEOUT).is_ok(),
        None => false,
    }
}

/// Probe every Glass port on `target`, in table order.
pub fn probe_all(target: &Target) -> Vec<PortProbe> {
    GLASS_PORTS
        .iter()
        .map(|&(port, role)| PortProbe {
            port,
            role,
            open: probe_port(target, port),
        })
        .collect()
}

/// Read-only facts about a Glass server working directory.
#[derive(Debug, Clone, Serialize)]
pub struct DirFacts {
    /// The directory as given.
    pub dir: String,
    /// True when `id_ed25519.pub` exists there.
    pub public_key_present: bool,
    /// SHA-256 of the public key file, hex — a fingerprint, safe to
    /// share; the key itself is public by design.
    pub public_key_sha256: Option<String>,
    /// Size of the peer database (`db_v2.sqlite3`) when present.
    pub peer_db_bytes: Option<u64>,
}

/// Collect directory facts; a missing directory is a typed absence,
/// not an error — status reporting must survive a fresh host.
pub fn dir_facts(dir: &Path) -> DirFacts {
    let pub_path: PathBuf = dir.join("id_ed25519.pub");
    let mut public_key_sha256 = None;
    if let Ok(mut file) = std::fs::File::open(&pub_path) {
        let mut bytes = Vec::new();
        // The public key file is a few hundred bytes; cap the read so
        // a hostile plant cannot make status read unbounded data.
        let mut capped = (&mut file).take(64 * 1024);
        if capped.read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
            public_key_sha256 = Some(format!("{:x}", Sha256::digest(&bytes)));
        }
    }
    let peer_db_bytes = std::fs::metadata(dir.join("db_v2.sqlite3"))
        .ok()
        .map(|m| m.len());
    DirFacts {
        dir: dir.display().to_string(),
        public_key_present: pub_path.exists(),
        public_key_sha256,
        peer_db_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_rejects_hostile_hosts() {
        // Adversarial half: injection-shaped and oversized hosts are
        // refused before any network work happens.
        assert!(Target::new("host; rm -rf /").is_err());
        assert!(Target::new("ho st").is_err());
        assert!(Target::new("").is_err());
        assert!(Target::new(&"a".repeat(HOST_LEN_MAX + 1)).is_err());
        assert!(Target::new("glass.example.org").is_ok());
        assert!(Target::new("127.0.0.1").is_ok());
    }

    #[test]
    fn probe_of_closed_loopback_port_is_false_not_panic() {
        let target = Target::new("127.0.0.1").expect("loopback is valid");
        // Port 9 (discard) is closed on any sane host.
        assert!(!probe_port(&target, 9));
    }

    #[test]
    fn dir_facts_on_missing_dir_report_absence() {
        let facts = dir_facts(Path::new("/nonexistent/glass-face-test"));
        assert!(!facts.public_key_present);
        assert!(facts.public_key_sha256.is_none());
        assert!(facts.peer_db_bytes.is_none());
    }
}
