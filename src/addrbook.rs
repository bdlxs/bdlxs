//! Carnet d'adresses de pairs (`peers.dat`) et liste de bannissement (`banned.dat`).

use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const MAX_ADDRS: usize = 1_000;
pub const BAN_TIME: Duration = Duration::from_secs(24 * 3600);

/// Écrit `content` dans `path` via un fichier temporaire puis un renommage.
fn write_atomic(path: &Path, content: &str) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(content.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// Réseau privé RFC 1918 de l'adresse (préfixe identifiant le bloc), s'il y en a un.
fn private_block(ip: &IpAddr) -> Option<u8> {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            match (o[0], o[1]) {
                (10, _) => Some(10),
                (172, 16..=31) => Some(172),
                (192, 168) => Some(192),
                _ => None,
            }
        }
        IpAddr::V6(_) => None,
    }
}

fn is_loopback(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v| v.is_loopback()),
    }
}

/// Adresse à laquelle un pair peut se connecter.
fn usable(addr: &SocketAddr) -> bool {
    let ip = addr.ip();
    addr.port() != 0
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && ip != IpAddr::from([255, 255, 255, 255])
}

/// Entier pseudo-aléatoire (graine aléatoire du processus), pour mélanger sans dépendance.
fn random_u64(salt: u64) -> u64 {
    let mut h = RandomState::new().build_hasher();
    h.write_u64(salt);
    h.finish()
}

pub struct AddrBook {
    path: PathBuf,
    /// Les adresses ayant déjà répondu d'abord, puis par ordre d'arrivée.
    addrs: Vec<SocketAddr>,
    good: HashSet<SocketAddr>,
}

impl AddrBook {
    /// Charge `path` ; fichier absent ou lignes illisibles ignorés.
    pub fn load(path: &Path) -> AddrBook {
        let mut book = AddrBook {
            path: path.to_path_buf(),
            addrs: Vec::new(),
            good: HashSet::new(),
        };
        if let Ok(text) = std::fs::read_to_string(path) {
            for line in text.lines() {
                let mut parts = line.split_whitespace();
                let Some(Ok(addr)) = parts.next().map(str::parse::<SocketAddr>) else {
                    continue;
                };
                book.add(addr);
                if parts.next() == Some("ok") {
                    book.good.insert(addr);
                }
            }
        }
        book
    }

    pub fn len(&self) -> usize {
        self.addrs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.addrs.is_empty()
    }

    pub fn save(&self) -> io::Result<()> {
        let mut out = String::new();
        for a in &self.addrs {
            out.push_str(&a.to_string());
            if self.good.contains(a) {
                out.push_str(" ok");
            }
            out.push('\n');
        }
        write_atomic(&self.path, &out)
    }

    /// Ajoute une adresse utilisable inconnue, tant que le carnet n'est pas plein.
    pub fn add(&mut self, addr: SocketAddr) {
        if usable(&addr) && self.addrs.len() < MAX_ADDRS && !self.addrs.contains(&addr) {
            self.addrs.push(addr);
        }
    }

    /// L'adresse a répondu : elle passe en tête des candidates.
    pub fn mark_good(&mut self, addr: SocketAddr) {
        if !usable(&addr) {
            return;
        }
        self.addrs.retain(|a| *a != addr);
        self.addrs.insert(0, addr);
        self.addrs.truncate(MAX_ADDRS);
        self.good.insert(addr);
    }

    /// Jusqu'à `n` adresses à essayer, les bonnes d'abord.
    pub fn candidates(&self, n: usize) -> Vec<SocketAddr> {
        let (mut good, rest): (Vec<_>, Vec<_>) = self
            .addrs
            .iter()
            .copied()
            .partition(|a| self.good.contains(a));
        good.extend(rest);
        good.truncate(n);
        good
    }

    /// Jusqu'à `n` adresses au hasard à donner à `for_peer` : adresses privées seulement à un
    /// pair du même réseau privé, adresses locales seulement à un pair local.
    pub fn sample(&self, n: usize, for_peer: &SocketAddr) -> Vec<SocketAddr> {
        let peer_ip = for_peer.ip();
        let mut out: Vec<SocketAddr> = self
            .addrs
            .iter()
            .copied()
            .filter(|a| {
                let ip = a.ip();
                if is_loopback(&ip) {
                    return is_loopback(&peer_ip);
                }
                match private_block(&ip) {
                    Some(block) => private_block(&peer_ip) == Some(block),
                    None => true,
                }
            })
            .collect();
        // Mélange de Fisher-Yates.
        let seed = random_u64(out.len() as u64);
        for i in (1..out.len()).rev() {
            let j = (random_u64(seed ^ i as u64) % (i as u64 + 1)) as usize;
            out.swap(i, j);
        }
        out.truncate(n);
        out
    }
}

pub struct BanList {
    path: PathBuf,
    /// Adresse IP → fin du bannissement (secondes Unix).
    until: HashMap<IpAddr, u64>,
}

fn secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl BanList {
    pub fn load(path: &Path) -> BanList {
        let mut until = HashMap::new();
        if let Ok(text) = std::fs::read_to_string(path) {
            for line in text.lines() {
                let mut parts = line.split_whitespace();
                if let (Some(Ok(ip)), Some(Ok(t))) = (
                    parts.next().map(str::parse::<IpAddr>),
                    parts.next().map(str::parse::<u64>),
                ) {
                    until.insert(ip, t);
                }
            }
        }
        BanList {
            path: path.to_path_buf(),
            until,
        }
    }

    /// Bannit `ip` pour `BAN_TIME` ; sans effet sur une adresse locale (127.0.0.0/8, ::1).
    pub fn ban(&mut self, ip: IpAddr, now: SystemTime) {
        if is_loopback(&ip) {
            return;
        }
        self.until.insert(ip, secs(now + BAN_TIME));
    }

    pub fn is_banned(&self, ip: IpAddr, now: SystemTime) -> bool {
        self.until.get(&ip).is_some_and(|t| *t >= secs(now))
    }

    /// Écrit les bannissements encore en cours.
    pub fn save(&self) -> io::Result<()> {
        let now = secs(SystemTime::now());
        let mut out = String::new();
        for (ip, t) in &self.until {
            if *t >= now {
                out.push_str(&format!("{ip} {t}\n"));
            }
        }
        write_atomic(&self.path, &out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use std::time::{Duration, SystemTime};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("monnaie-ab-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn a(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn addrbook_roundtrip_and_cap() {
        let dir = temp_dir("cap");
        let path = dir.join("peers.dat");
        let mut book = AddrBook::load(&path);
        for i in 0..1_500u32 {
            book.add(SocketAddr::from((
                [198, 51, (i / 250) as u8, (i % 250) as u8 + 1],
                39735,
            )));
        }
        assert_eq!(book.len(), MAX_ADDRS);
        book.mark_good(a("198.51.3.7:39735"));
        book.save().unwrap();
        let again = AddrBook::load(&path);
        assert_eq!(again.len(), MAX_ADDRS);
        assert_eq!(again.candidates(1), vec![a("198.51.3.7:39735")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_peers_file_ignored() {
        let dir = temp_dir("corrupt");
        let path = dir.join("peers.dat");
        std::fs::write(
            &path,
            "n'importe quoi\n203.0.113.9:39735\n\u{0}\u{1}\n999.1.1.1:5\n",
        )
        .unwrap();
        let book = AddrBook::load(&path);
        assert_eq!(book.candidates(10), vec![a("203.0.113.9:39735")]);
        let missing = AddrBook::load(&dir.join("absent.dat"));
        assert_eq!(missing.len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unusable_addresses_not_kept() {
        let dir = temp_dir("unusable");
        let mut book = AddrBook::load(&dir.join("peers.dat"));
        book.add(a("0.0.0.0:39735"));
        book.add(a("203.0.113.9:0"));
        book.add(a("224.0.0.1:39735"));
        assert_eq!(book.len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_addresses_only_for_private_peers() {
        let dir = temp_dir("private");
        let mut book = AddrBook::load(&dir.join("peers.dat"));
        for s in [
            "10.0.0.5:1",
            "172.16.4.4:1",
            "192.168.1.20:1",
            "203.0.113.7:1",
            "127.0.0.1:1",
        ] {
            book.add(a(s));
        }
        let public = book.sample(100, &a("203.0.113.5:39735"));
        assert_eq!(public, vec![a("203.0.113.7:1")]);
        let mut lan = book.sample(100, &a("192.168.1.9:39735"));
        lan.sort();
        assert_eq!(lan, vec![a("192.168.1.20:1"), a("203.0.113.7:1")]);
        let local = book.sample(100, &a("127.0.0.1:40000"));
        assert!(local.contains(&a("127.0.0.1:1")));
        assert!(book.sample(1, &a("203.0.113.5:39735")).len() <= 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ban_expires_after_24h_and_survives_restart() {
        let dir = temp_dir("ban");
        let path = dir.join("banned.dat");
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let ip: std::net::IpAddr = "203.0.113.66".parse().unwrap();
        let mut bans = BanList::load(&path);
        bans.ban(ip, t);
        assert!(bans.is_banned(ip, t));
        bans.save().unwrap();
        let bans = BanList::load(&path);
        assert!(bans.is_banned(ip, t + Duration::from_secs(23 * 3600)));
        assert!(!bans.is_banned(ip, t + BAN_TIME + Duration::from_secs(1)));
        assert!(!bans.is_banned("203.0.113.67".parse().unwrap(), t));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loopback_never_banned() {
        let dir = temp_dir("loop");
        let mut bans = BanList::load(&dir.join("banned.dat"));
        let now = SystemTime::now();
        bans.ban("127.0.0.2".parse().unwrap(), now);
        bans.ban("::1".parse().unwrap(), now);
        assert!(!bans.is_banned("127.0.0.2".parse().unwrap(), now));
        assert!(!bans.is_banned("::1".parse().unwrap(), now));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
