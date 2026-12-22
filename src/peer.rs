//! Connexion à un pair et handshake version/verack (protocole 70015).
//!
//! Gestion de la santé des pairs : capacités (NODE_NETWORK), succès/échecs, backoff exponentiel.

use crate::message::{put_varint, read_message, write_message, Reader};
use crate::params;
use std::io;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const PROTOCOL_VERSION: i32 = 70015;
const USER_AGENT: &str = "/monnaie:0.1.0/";
pub const NODE_NETWORK: u64 = 1;

/// Erreurs classifiées pour la gestion du backoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerErrorKind {
    /// Erreur réseau transitoire : timeout, EAGAIN, connexion refusée, reset.
    /// Le pair peut être réessayé après backoff.
    Transient,
    /// Erreur de protocole/validation : bloc invalide, en-tête invalide, checksum.
    /// Le pair est suspect mais pas banni définitivement.
    Protocol,
    /// Erreur fatale locale (ex: disque plein, corruption DB).
    /// Ne pénalise pas le pair.
    Local,
}

impl PeerErrorKind {
    /// Classifie une erreur `io::Error` en `PeerErrorKind`.
    pub fn from_io_error(e: &io::Error) -> Self {
        use io::ErrorKind::*;
        match e.kind() {
            TimedOut | WouldBlock | ConnectionRefused | ConnectionReset | BrokenPipe
            | UnexpectedEof | NotConnected | Interrupted => PeerErrorKind::Transient,
            _ => PeerErrorKind::Protocol,
        }
    }

    /// Classifie une erreur `String` (depuis `IbdError`, `sync_headers`, etc.) en `PeerErrorKind`.
    pub fn from_string(s: &str) -> Self {
        let lower = s.to_ascii_lowercase();
        // Erreurs locales (disque, mémoire, permissions) : ne pas pénaliser le pair
        if lower.contains("disque plein")
            || lower.contains("disk full")
            || lower.contains("espace insuffisant")
            || lower.contains("no space left")
            || lower.contains("corruption")
            || lower.contains("corrupted")
            || lower.contains("database")
            || lower.contains("db ")
            || lower.contains("redb")
            || lower.contains("permission denied")
            || lower.contains("accès refusé")
            || lower.contains("mémoire insuffisante")
            || lower.contains("out of memory")
            || lower.contains("allocation")
            || lower.contains("oom")
        {
            PeerErrorKind::Local
        } else if lower.contains("timeout")
            || lower.contains("eagain")
            || lower.contains("would block")
            || lower.contains("connection refused")
            || lower.contains("connection reset")
            || lower.contains("broken pipe")
            || lower.contains("unexpected eof")
            || lower.contains("not connected")
            || lower.contains("interrupted")
            || lower.contains("connexion impossible")
            || lower.contains("délai")
            || lower.contains("timed out")
        {
            PeerErrorKind::Transient
        } else if lower.contains("invalide")
            || lower.contains("checksum")
            || lower.contains("bloc invalide")
            || lower.contains("en-tête")
            || lower.contains("pow")
            || lower.contains("checkpoint")
            || lower.contains("pas node_network")
            || lower.contains("bloc invalide du pair")
        {
            PeerErrorKind::Protocol
        } else {
            PeerErrorKind::Transient
        }
    }
}

/// Information persistée sur un pair : capacités, santé, backoff.
#[derive(Debug, Clone)]
pub struct PeerInfo {
    pub addr: SocketAddr,
    pub services: u64,
    pub user_agent: String,
    pub start_height: i32,
    /// Dernière fois où le pair a répondu avec succès.
    pub last_seen: Instant,
    /// Échecs consécutifs (réinitialisés à 0 sur succès).
    pub consecutive_failures: u32,
    /// Instant jusqu'auquel le pair est en backoff (None = pas de backoff).
    pub backoff_until: Option<Instant>,
    /// True si NODE_NETWORK confirmé (pair d'archive).
    pub is_archive: bool,
    /// Compteur atomique pour l'utilisation concurrente (combien de workers l'utilisent).
    pub in_use: Arc<AtomicU32>,
}

impl PeerInfo {
    /// Crée un PeerInfo depuis un Peer connecté.
    pub fn from_peer(peer: &Peer) -> Self {
        let is_archive = peer.serves_blocks();
        PeerInfo {
            addr: peer.addr,
            services: peer.services,
            user_agent: peer.user_agent.clone(),
            start_height: peer.start_height,
            last_seen: Instant::now(),
            consecutive_failures: 0,
            backoff_until: None,
            is_archive,
            in_use: Arc::new(AtomicU32::new(0)),
        }
    }

    /// Vrai si le pair est actuellement en backoff.
    pub fn is_backing_off(&self) -> bool {
        self.backoff_until
            .map_or(false, |until| Instant::now() < until)
    }

    /// Vrai si le pair est sain (pas en backoff, peu d'échecs).
    pub fn is_healthy(&self) -> bool {
        !self.is_backing_off() && self.consecutive_failures < 5
    }

    /// Vrai si le pair peut servir des blocs (archive) et est sain.
    pub fn can_serve_blocks(&self) -> bool {
        self.is_archive && self.is_healthy()
    }

    /// Vrai si le pair peut servir des en-têtes (toujours, même non-archive, si sain).
    pub fn can_serve_headers(&self) -> bool {
        self.is_healthy()
    }

    /// Enregistre un succès : réinitialise échecs, met à jour last_seen, retire backoff.
    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.backoff_until = None;
        self.last_seen = Instant::now();
    }

    /// Enregistre un échec : incrémente échecs, applique backoff exponentiel selon le type.
    pub fn record_failure(&mut self, kind: PeerErrorKind) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if kind == PeerErrorKind::Transient {
            // Backoff exponentiel : 2s, 4s, 8s, 16s, 32s, 60s max
            // exp va jusqu'à 6 : 2^6 = 64 -> plafonné à 60
            let base_secs = 2u64;
            let exp = self.consecutive_failures.min(6) as u32;
            let delay = base_secs.saturating_pow(exp).min(60);
            self.backoff_until = Some(Instant::now() + Duration::from_secs(delay));
        } else if kind == PeerErrorKind::Protocol {
            // Backoff exponentiel plus court pour erreur protocole : 1s, 2s, 4s, 8s, 16s, max 30s
            // 2^(n-1) pour n=1..5 : 1, 2, 4, 8, 16 ; n=6 -> 2^5 = 32 -> plafonné à 30
            let base_secs = 2u64;
            let exp = self.consecutive_failures.saturating_sub(1).min(5) as u32;
            let delay = base_secs.saturating_pow(exp).min(30);
            self.backoff_until = Some(Instant::now() + Duration::from_secs(delay));
        }
        // Local error : ne pénalise pas le pair
    }

    /// Tente de réserver le pair pour un worker (atomic).
    /// Retourne true si réservation réussie (in_use passe de 0 à 1).
    pub fn try_acquire(&self) -> bool {
        self.in_use
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
    }

    /// Libère le pair après utilisation.
    pub fn release(&self) {
        self.in_use.store(0, Ordering::Release);
    }

    /// Vrai si le pair est actuellement utilisé par un worker.
    pub fn is_in_use(&self) -> bool {
        self.in_use.load(Ordering::Relaxed) > 0
    }
}

pub struct Peer {
    stream: TcpStream,
    pub addr: SocketAddr,
    pub version: i32,
    pub services: u64,
    pub user_agent: String,
    pub start_height: i32,
}

/// Adresse réseau sans l'horodatage (26 octets) : 0.0.0.0:0 en IPv4-mappé IPv6.
fn put_net_addr(buf: &mut Vec<u8>, services: u64) {
    buf.extend_from_slice(&services.to_le_bytes());
    buf.extend_from_slice(&[0u8; 10]);
    buf.extend_from_slice(&[0xff, 0xff, 0, 0, 0, 0]);
    buf.extend_from_slice(&0u16.to_be_bytes());
}

fn build_version() -> Vec<u8> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let mut p = Vec::new();
    p.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    p.extend_from_slice(&0u64.to_le_bytes()); // services : aucun (client léger)
    p.extend_from_slice(&(now.as_secs() as i64).to_le_bytes());
    put_net_addr(&mut p, 0); // addr_recv
    put_net_addr(&mut p, 0); // addr_from
    p.extend_from_slice(&(now.as_nanos() as u64).to_le_bytes()); // nonce
    put_varint(&mut p, USER_AGENT.len() as u64);
    p.extend_from_slice(USER_AGENT.as_bytes());
    p.extend_from_slice(&0i32.to_le_bytes()); // start_height
    p.push(0); // relay = false : pas de transactions non demandées
    p
}

impl Peer {
    pub fn connect(addr: SocketAddr) -> io::Result<Peer> {
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        stream.set_write_timeout(Some(Duration::from_secs(30)))?;
        stream.set_nodelay(true)?;

        write_message(
            &mut stream,
            params::chain().magic,
            "version",
            &build_version(),
        )?;

        let mut got_version = false;
        let mut got_verack = false;
        let mut version: i32 = 0;
        let mut services: u64 = 0;
        let mut user_agent = String::new();
        let mut start_height: i32 = 0;

        while !(got_version && got_verack) {
            let (cmd, payload) = read_message(&mut stream, params::chain().magic)?;
            match cmd.as_str() {
                "version" => {
                    let mut r = Reader::new(&payload);
                    version = r.i32()?;
                    services = r.u64()?;
                    r.i64()?; // timestamp
                    r.take(26)?; // addr_recv
                    r.take(26)?; // addr_from
                    r.u64()?; // nonce
                    let ua_len = r.varint()? as usize;
                    user_agent = String::from_utf8_lossy(r.take(ua_len)?).into_owned();
                    start_height = r.i32()?;
                    write_message(&mut stream, params::chain().magic, "verack", &[])?;
                    got_version = true;
                }
                "verack" => got_verack = true,
                _ => {}
            }
        }

        Ok(Peer {
            stream,
            addr,
            version,
            services,
            user_agent,
            start_height,
        })
    }

    /// Vrai si le pair annonce l'historique complet (NODE_NETWORK).
    pub fn serves_blocks(&self) -> bool {
        self.services & NODE_NETWORK != 0
    }

    pub fn send(&mut self, command: &str, payload: &[u8]) -> io::Result<()> {
        write_message(&mut self.stream, params::chain().magic, command, payload)
    }

    pub fn recv(&mut self) -> io::Result<(String, Vec<u8>)> {
        read_message(&mut self.stream, params::chain().magic)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    #[test]
    fn peer_error_kind_from_io_error() {
        assert_eq!(
            PeerErrorKind::from_io_error(&io::Error::new(io::ErrorKind::TimedOut, "timeout")),
            PeerErrorKind::Transient
        );
        assert_eq!(
            PeerErrorKind::from_io_error(&io::Error::new(io::ErrorKind::WouldBlock, "eagain")),
            PeerErrorKind::Transient
        );
        assert_eq!(
            PeerErrorKind::from_io_error(&io::Error::new(
                io::ErrorKind::ConnectionRefused,
                "refused"
            )),
            PeerErrorKind::Transient
        );
        assert_eq!(
            PeerErrorKind::from_io_error(&io::Error::new(io::ErrorKind::ConnectionReset, "reset")),
            PeerErrorKind::Transient
        );
        assert_eq!(
            PeerErrorKind::from_io_error(&io::Error::new(io::ErrorKind::UnexpectedEof, "eof")),
            PeerErrorKind::Transient
        );
        assert_eq!(
            PeerErrorKind::from_io_error(&io::Error::new(io::ErrorKind::InvalidData, "bad data")),
            PeerErrorKind::Protocol
        );
    }

    #[test]
    fn peer_error_kind_from_string() {
        assert_eq!(
            PeerErrorKind::from_string("timeout"),
            PeerErrorKind::Transient
        );
        assert_eq!(
            PeerErrorKind::from_string("EAGAIN"),
            PeerErrorKind::Transient
        );
        assert_eq!(
            PeerErrorKind::from_string("connection refused"),
            PeerErrorKind::Transient
        );
        assert_eq!(
            PeerErrorKind::from_string("connection reset"),
            PeerErrorKind::Transient
        );
        assert_eq!(
            PeerErrorKind::from_string("connexion impossible"),
            PeerErrorKind::Transient
        );
        assert_eq!(
            PeerErrorKind::from_string("bloc invalide"),
            PeerErrorKind::Protocol
        );
        assert_eq!(
            PeerErrorKind::from_string("checksum invalide"),
            PeerErrorKind::Protocol
        );
        assert_eq!(
            PeerErrorKind::from_string("PoW invalide"),
            PeerErrorKind::Protocol
        );
        assert_eq!(
            PeerErrorKind::from_string("checkpoint non respecté"),
            PeerErrorKind::Protocol
        );
        // Par défaut : transient
        assert_eq!(
            PeerErrorKind::from_string("autre erreur"),
            PeerErrorKind::Transient
        );
    }

    #[test]
    fn peer_info_health_and_backoff() {
        let mut info = PeerInfo {
            addr: "127.0.0.1:62458".parse().unwrap(),
            services: NODE_NETWORK,
            user_agent: "/test:1.0/".into(),
            start_height: 100,
            last_seen: Instant::now(),
            consecutive_failures: 0,
            backoff_until: None,
            is_archive: true,
            in_use: Arc::new(AtomicU32::new(0)),
        };

        // Pair sain au début
        assert!(info.is_healthy());
        assert!(info.can_serve_blocks());
        assert!(info.can_serve_headers());

        // Échec transient -> backoff
        info.record_failure(PeerErrorKind::Transient);
        assert_eq!(info.consecutive_failures, 1);
        assert!(info.is_backing_off());
        assert!(!info.is_healthy());
        assert!(!info.can_serve_blocks());

        // Succès -> reset
        info.record_success();
        assert_eq!(info.consecutive_failures, 0);
        assert!(!info.is_backing_off());
        assert!(info.is_healthy());
        assert!(info.can_serve_blocks());

        // Plusieurs échecs -> backoff exponentiel
        for i in 1..=3 {
            info.record_failure(PeerErrorKind::Transient);
            assert_eq!(info.consecutive_failures, i);
            assert!(info.is_backing_off());
        }

        // Erreur protocole -> backoff plus court (nouveau pair pour test isolé)
        let mut info2 = PeerInfo {
            addr: "127.0.0.1:62459".parse().unwrap(),
            services: NODE_NETWORK,
            user_agent: "/test:1.0/".into(),
            start_height: 100,
            last_seen: Instant::now(),
            consecutive_failures: 0,
            backoff_until: None,
            is_archive: true,
            in_use: Arc::new(AtomicU32::new(0)),
        };
        info2.record_failure(PeerErrorKind::Protocol);
        assert_eq!(info2.consecutive_failures, 1);
        assert!(info2.is_backing_off());
    }

    #[test]
    fn peer_info_non_archive_can_serve_headers() {
        let mut info = PeerInfo {
            addr: "127.0.0.1:62458".parse().unwrap(),
            services: 0x42c, // NODE_WITNESS | NODE_BLOOM | NODE_COMPACT_FILTERS
            user_agent: "/test:1.0/".into(),
            start_height: 100,
            last_seen: Instant::now(),
            consecutive_failures: 0,
            backoff_until: None,
            is_archive: false,
            in_use: Arc::new(AtomicU32::new(0)),
        };

        assert!(!info.can_serve_blocks());
        assert!(info.can_serve_headers());

        info.record_failure(PeerErrorKind::Transient);
        assert!(!info.can_serve_headers());
    }

    #[test]
    fn peer_info_try_acquire_release() {
        let info = PeerInfo {
            addr: "127.0.0.1:62458".parse().unwrap(),
            services: NODE_NETWORK,
            user_agent: "/test:1.0/".into(),
            start_height: 100,
            last_seen: Instant::now(),
            consecutive_failures: 0,
            backoff_until: None,
            is_archive: true,
            in_use: Arc::new(AtomicU32::new(0)),
        };

        assert!(!info.is_in_use());
        assert!(info.try_acquire());
        assert!(info.is_in_use());
        assert!(!info.try_acquire()); // déjà acquis
        info.release();
        assert!(!info.is_in_use());
        assert!(info.try_acquire());
    }

    #[test]
    fn peer_info_protocol_backoff_exponential_and_cap() {
        // Vérifier que Protocol backoff = 1s, 2s, 4s, 8s, 16s, 30s max
        let mut info = PeerInfo {
            addr: "127.0.0.1:62460".parse().unwrap(),
            services: NODE_NETWORK,
            user_agent: "/test:1.0/".into(),
            start_height: 100,
            last_seen: Instant::now(),
            consecutive_failures: 0,
            backoff_until: None,
            is_archive: true,
            in_use: Arc::new(AtomicU32::new(0)),
        };

        // 1er échec -> 1s
        let before1 = Instant::now();
        info.record_failure(PeerErrorKind::Protocol);
        assert_eq!(info.consecutive_failures, 1);
        assert!(info.is_backing_off());
        let delay1 = info
            .backoff_until
            .unwrap()
            .duration_since(before1)
            .as_secs();
        assert_eq!(delay1, 1);

        // 2e échec -> 2s
        let before2 = Instant::now();
        info.record_failure(PeerErrorKind::Protocol);
        assert_eq!(info.consecutive_failures, 2);
        let delay2 = info
            .backoff_until
            .unwrap()
            .duration_since(before2)
            .as_secs();
        assert_eq!(delay2, 2);

        // 3e échec -> 4s
        let before3 = Instant::now();
        info.record_failure(PeerErrorKind::Protocol);
        assert_eq!(info.consecutive_failures, 3);
        let delay3 = info
            .backoff_until
            .unwrap()
            .duration_since(before3)
            .as_secs();
        assert_eq!(delay3, 4);

        // 4e échec -> 8s
        let before4 = Instant::now();
        info.record_failure(PeerErrorKind::Protocol);
        assert_eq!(info.consecutive_failures, 4);
        let delay4 = info
            .backoff_until
            .unwrap()
            .duration_since(before4)
            .as_secs();
        assert_eq!(delay4, 8);

        // 5e échec -> 16s
        let before5 = Instant::now();
        info.record_failure(PeerErrorKind::Protocol);
        assert_eq!(info.consecutive_failures, 5);
        let delay5 = info
            .backoff_until
            .unwrap()
            .duration_since(before5)
            .as_secs();
        assert_eq!(delay5, 16);

        // 6e échec -> plafonné à 30s
        let before6 = Instant::now();
        info.record_failure(PeerErrorKind::Protocol);
        assert_eq!(info.consecutive_failures, 6);
        let delay6 = info
            .backoff_until
            .unwrap()
            .duration_since(before6)
            .as_secs();
        assert_eq!(delay6, 30);

        // 7e échec -> toujours 30s (plafond)
        let before7 = Instant::now();
        info.record_failure(PeerErrorKind::Protocol);
        assert_eq!(info.consecutive_failures, 7);
        let delay7 = info
            .backoff_until
            .unwrap()
            .duration_since(before7)
            .as_secs();
        assert_eq!(delay7, 30);
    }

    #[test]
    fn peer_info_transient_backoff_exponential_and_cap() {
        // Vérifier que Transient backoff = 2s, 4s, 8s, 16s, 32s, 60s max
        let mut info = PeerInfo {
            addr: "127.0.0.1:62461".parse().unwrap(),
            services: NODE_NETWORK,
            user_agent: "/test:1.0/".into(),
            start_height: 100,
            last_seen: Instant::now(),
            consecutive_failures: 0,
            backoff_until: None,
            is_archive: true,
            in_use: Arc::new(AtomicU32::new(0)),
        };

        // 1er échec -> 2s
        let before1 = Instant::now();
        info.record_failure(PeerErrorKind::Transient);
        assert_eq!(info.consecutive_failures, 1);
        let delay1 = info
            .backoff_until
            .unwrap()
            .duration_since(before1)
            .as_secs();
        assert_eq!(delay1, 2);

        // 2e échec -> 4s
        let before2 = Instant::now();
        info.record_failure(PeerErrorKind::Transient);
        assert_eq!(info.consecutive_failures, 2);
        let delay2 = info
            .backoff_until
            .unwrap()
            .duration_since(before2)
            .as_secs();
        assert_eq!(delay2, 4);

        // 3e échec -> 8s
        let before3 = Instant::now();
        info.record_failure(PeerErrorKind::Transient);
        assert_eq!(info.consecutive_failures, 3);
        let delay3 = info
            .backoff_until
            .unwrap()
            .duration_since(before3)
            .as_secs();
        assert_eq!(delay3, 8);

        // 4e échec -> 16s
        let before4 = Instant::now();
        info.record_failure(PeerErrorKind::Transient);
        assert_eq!(info.consecutive_failures, 4);
        let delay4 = info
            .backoff_until
            .unwrap()
            .duration_since(before4)
            .as_secs();
        assert_eq!(delay4, 16);

        // 5e échec -> 32s
        let before5 = Instant::now();
        info.record_failure(PeerErrorKind::Transient);
        assert_eq!(info.consecutive_failures, 5);
        let delay5 = info
            .backoff_until
            .unwrap()
            .duration_since(before5)
            .as_secs();
        assert_eq!(delay5, 32);

        // 6e échec -> plafonné à 60s
        let before6 = Instant::now();
        info.record_failure(PeerErrorKind::Transient);
        assert_eq!(info.consecutive_failures, 6);
        let delay6 = info
            .backoff_until
            .unwrap()
            .duration_since(before6)
            .as_secs();
        assert_eq!(delay6, 60);

        // 7e échec -> toujours 60s
        let before7 = Instant::now();
        info.record_failure(PeerErrorKind::Transient);
        assert_eq!(info.consecutive_failures, 7);
        let delay7 = info
            .backoff_until
            .unwrap()
            .duration_since(before7)
            .as_secs();
        assert_eq!(delay7, 60);
    }

    #[test]
    fn peer_error_kind_from_string_local_errors() {
        // Erreurs disque
        assert_eq!(
            PeerErrorKind::from_string("disque plein"),
            PeerErrorKind::Local
        );
        assert_eq!(
            PeerErrorKind::from_string("disk full"),
            PeerErrorKind::Local
        );
        assert_eq!(
            PeerErrorKind::from_string("no space left on device"),
            PeerErrorKind::Local
        );

        // Corruption DB
        assert_eq!(
            PeerErrorKind::from_string("database corruption"),
            PeerErrorKind::Local
        );
        assert_eq!(
            PeerErrorKind::from_string("redb error"),
            PeerErrorKind::Local
        );
        assert_eq!(
            PeerErrorKind::from_string("corrupted database"),
            PeerErrorKind::Local
        );

        // Permission denied
        assert_eq!(
            PeerErrorKind::from_string("permission denied"),
            PeerErrorKind::Local
        );
        assert_eq!(
            PeerErrorKind::from_string("accès refusé"),
            PeerErrorKind::Local
        );

        // Mémoire insuffisante
        assert_eq!(
            PeerErrorKind::from_string("out of memory"),
            PeerErrorKind::Local
        );
        assert_eq!(
            PeerErrorKind::from_string("mémoire insuffisante"),
            PeerErrorKind::Local
        );
        assert_eq!(
            PeerErrorKind::from_string("allocation failed"),
            PeerErrorKind::Local
        );
    }

    #[test]
    fn peer_info_connected_record_success() {
        let mut info = PeerInfo {
            addr: "127.0.0.1:62462".parse().unwrap(),
            services: NODE_NETWORK,
            user_agent: "/test:1.0/".into(),
            start_height: 100,
            last_seen: Instant::now() - Duration::from_secs(3600), // ancien
            consecutive_failures: 3,
            backoff_until: Some(Instant::now() + Duration::from_secs(10)),
            is_archive: true,
            in_use: Arc::new(AtomicU32::new(0)),
        };

        // Pair en mauvais état
        assert!(info.is_backing_off());
        assert_eq!(info.consecutive_failures, 3);

        // record_success() simule PeerEvent::Connected
        info.record_success();

        // État rétabli
        assert!(!info.is_backing_off());
        assert_eq!(info.consecutive_failures, 0);
        // last_seen mis à jour (récent)
        assert!(info.last_seen.elapsed() < Duration::from_secs(1));
    }
}
