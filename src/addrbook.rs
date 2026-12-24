//! Carnet d'adresses de pairs (`peers.dat`) et liste de bannissement (`banned.dat`).

use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const MAX_ADDRS: usize = 1_000;
/// Adresses gardées au plus par groupe de réseau (/16 en IPv4, /32 en IPv6), hors bonnes.
pub const MAX_PER_GROUP: usize = 32;
/// Adresses éprouvées gardées au plus par groupe de réseau.
pub const MAX_GOOD_PER_GROUP: usize = 8;
/// Au-delà de ce nombre de /64 bannis dans un même /48, c'est le /48 qui est banni.
pub const MAX_V6_PER_48: usize = 16;
/// Échecs de connexion de suite avant de retirer une adresse (ou de rétrograder une bonne).
pub const MAX_FAILURES: u32 = 5;
/// Attente après un premier échec, doublée à chaque suivant.
const RETRY_BASE: Duration = Duration::from_secs(60);
pub const BAN_TIME: Duration = Duration::from_secs(24 * 3600);
/// Bannissements en cours gardés au plus.
pub const MAX_BANS: usize = 10_000;

/// Écrit `content` dans `path` via un fichier temporaire puis un renommage.
fn write_atomic(path: &Path, content: &str) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(content.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// Adresse sous sa forme canonique (IPv4 « mappée » en IPv6 → IPv4).
fn canon(addr: &SocketAddr) -> SocketAddr {
    SocketAddr::new(addr.ip().to_canonical(), addr.port())
}

/// Réseau privé de l'adresse (RFC 1918, partagé 100.64/10, ULA IPv6), s'il y en a un.
fn private_block(ip: &IpAddr) -> Option<u8> {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            match (o[0], o[1]) {
                (10, _) => Some(10),
                (172, 16..=31) => Some(172),
                (192, 168) => Some(192),
                (100, 64..=127) => Some(100),
                _ => None,
            }
        }
        IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00 == 0xfc00).then_some(0xfc),
    }
}

/// Adresse de cette machine ou d'un réseau privé.
pub fn is_local(ip: &IpAddr) -> bool {
    is_loopback(ip) || private_block(ip).is_some()
}

/// Comme `is_local`, sans 100.64.0.0/10 : ces adresses sont partagées entre abonnés d'un opérateur.
pub fn is_home(ip: &IpAddr) -> bool {
    is_local(ip) && private_block(ip) != Some(100)
}

fn is_loopback(ip: &IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

/// Groupe de réseau : /16 en IPv4, /32 en IPv6.
pub fn group(ip: &IpAddr) -> (bool, u32) {
    match ip.to_canonical() {
        IpAddr::V4(v4) => (false, u32::from(v4) >> 16),
        IpAddr::V6(v6) => (true, (u128::from(v6) >> 96) as u32),
    }
}

/// Adresse donnée à un visiteur venu par un relais (`--relay-listen`), dont la vraie est inconnue :
/// prise dans 240.0.0.0/16, qui n'existe pas sur Internet. Une par connexion, toutes du même groupe.
pub fn relayed(id: u64, port: u16) -> SocketAddr {
    SocketAddr::from(([240, 0, (id >> 8) as u8, id as u8], port))
}

/// Adresse commune à tous les visiteurs d'un relais, pour les compter ensemble.
pub const RELAY_HOST: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(240, 0, 0, 0));

pub fn is_relayed(ip: &IpAddr) -> bool {
    matches!(ip.to_canonical(), IpAddr::V4(v4) if v4.octets()[..2] == [240, 0])
}

/// Adresse à laquelle un pair peut se connecter.
fn usable(addr: &SocketAddr) -> bool {
    let ip = addr.ip().to_canonical();
    addr.port() != 0
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !match ip {
            IpAddr::V4(v4) => v4.is_link_local() || v4.octets()[0] >= 240,
            IpAddr::V6(v6) => v6.segments()[0] & 0xffc0 == 0xfe80,
        }
}

/// Les deux adresses se joignent par le même réseau : boucle locale, même bloc privé ou
/// Internet. Un pair qui répond sur l'un ne prouve rien sur l'état des autres.
pub fn same_network(a: &IpAddr, b: &IpAddr) -> bool {
    is_loopback(a) == is_loopback(b) && private_block(a) == private_block(b)
}

/// `ip` a un sens pour `peer` : adresse locale seulement pour un pair local, adresse privée
/// seulement pour un pair du même réseau privé.
fn shareable(ip: &IpAddr, peer: &IpAddr) -> bool {
    if is_loopback(ip) {
        return is_loopback(peer);
    }
    match private_block(ip) {
        Some(block) => private_block(peer) == Some(block),
        None => true,
    }
}

/// Entier pseudo-aléatoire (graine aléatoire du processus), pour mélanger sans dépendance.
fn random_u64(salt: u64) -> u64 {
    let mut h = RandomState::new().build_hasher();
    h.write_u64(salt);
    h.finish()
}

/// Mélange de Fisher-Yates.
pub(crate) fn shuffle<T>(v: &mut [T]) {
    let seed = random_u64(v.len() as u64);
    for i in (1..v.len()).rev() {
        let j = (random_u64(seed ^ i as u64) % (i as u64 + 1)) as usize;
        v.swap(i, j);
    }
}

struct Entry {
    addr: SocketAddr,
    /// L'adresse a déjà répondu.
    good: bool,
    /// Échecs de connexion de suite, et fin de l'attente avant un nouvel essai.
    failures: u32,
    retry_at: Option<Instant>,
}

impl Entry {
    fn new(addr: SocketAddr, good: bool) -> Entry {
        Entry {
            addr,
            good,
            failures: 0,
            retry_at: None,
        }
    }
}

pub struct AddrBook {
    path: PathBuf,
    /// Les adresses ayant répondu le plus récemment d'abord.
    entries: Vec<Entry>,
    /// Modifié depuis le dernier enregistrement ; `new_good` : une adresse vient de répondre
    /// pour la première fois, à enregistrer sans attendre.
    dirty: bool,
    new_good: bool,
}

impl AddrBook {
    /// Charge `path` ; fichier absent ou lignes illisibles ignorés.
    pub fn load(path: &Path) -> AddrBook {
        let mut book = AddrBook {
            path: path.to_path_buf(),
            entries: Vec::new(),
            dirty: false,
            new_good: false,
        };
        if let Ok(text) = std::fs::read_to_string(path) {
            let mut good = Vec::new();
            for line in text.lines() {
                let mut parts = line.split_whitespace();
                let Some(Ok(addr)) = parts.next().map(str::parse::<SocketAddr>) else {
                    continue;
                };
                if parts.next() == Some("ok") {
                    good.push(addr);
                } else {
                    book.add(addr);
                }
            }
            for addr in good.into_iter().rev() {
                book.mark_good(addr);
            }
        }
        book.saved();
        book
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn good_len(&self) -> usize {
        self.entries.iter().filter(|e| e.good).count()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn has_new_good(&self) -> bool {
        self.new_good
    }

    /// Le contenu actuel est enregistré (ou son écriture vient d'échouer : prochain essai à la
    /// prochaine modification).
    pub fn saved(&mut self) {
        self.dirty = false;
        self.new_good = false;
    }

    pub fn save(&self) -> io::Result<()> {
        let mut out = String::new();
        for e in &self.entries {
            out.push_str(&e.addr.to_string());
            if e.good {
                out.push_str(" ok");
            }
            out.push('\n');
        }
        write_atomic(&self.path, &out)
    }

    fn position(&self, addr: &SocketAddr) -> Option<usize> {
        self.entries.iter().position(|e| e.addr == *addr)
    }

    /// Fait de la place : retire une adresse au hasard parmi celles qui n'ont jamais répondu,
    /// sinon la bonne la plus ancienne si `allow_good`.
    fn make_room(&mut self, allow_good: bool) -> bool {
        let others: Vec<usize> = (0..self.entries.len())
            .filter(|i| !self.entries[*i].good)
            .collect();
        if !others.is_empty() {
            let pick = others[(random_u64(others.len() as u64) % others.len() as u64) as usize];
            self.entries.remove(pick);
            return true;
        }
        if allow_good && !self.entries.is_empty() {
            self.entries.pop();
            return true;
        }
        false
    }

    /// Ajoute une adresse utilisable inconnue. Au plus `MAX_PER_GROUP` adresses non éprouvées
    /// par groupe de réseau ; carnet plein : une adresse non éprouvée au hasard laisse sa place.
    pub fn add(&mut self, addr: SocketAddr) {
        let addr = canon(&addr);
        if !usable(&addr) || self.position(&addr).is_some() {
            return;
        }
        let g = group(&addr.ip());
        let same_group = self
            .entries
            .iter()
            .filter(|e| !e.good && group(&e.addr.ip()) == g)
            .count();
        if same_group >= MAX_PER_GROUP {
            return;
        }
        if self.entries.len() >= MAX_ADDRS && !self.make_room(false) {
            return;
        }
        self.entries.push(Entry::new(addr, false));
        self.dirty = true;
    }

    /// Ajoute une adresse donnée par `peer` : il ne peut pas nous envoyer vers notre propre
    /// machine ni vers un réseau privé dont il ne fait pas partie.
    pub fn add_from(&mut self, addr: SocketAddr, peer: &SocketAddr) {
        if shareable(&canon(&addr).ip(), &canon(peer).ip()) {
            self.add(addr);
        }
    }

    /// L'adresse a répondu : elle passe en tête des candidates.
    pub fn mark_good(&mut self, addr: SocketAddr) {
        let addr = canon(&addr);
        if !usable(&addr) {
            return;
        }
        let known = self.entries.iter().any(|e| e.good && e.addr == addr);
        self.dirty = true;
        self.new_good |= !known;
        // Une seule entrée éprouvée par machine : l'ancienne (autre port) est remplacée.
        self.entries
            .retain(|e| e.addr != addr && !(e.good && e.addr.ip() == addr.ip()));
        let g = group(&addr.ip());
        let same_group: Vec<usize> = (0..self.entries.len())
            .filter(|i| self.entries[*i].good && group(&self.entries[*i].addr.ip()) == g)
            .collect();
        if same_group.len() >= MAX_GOOD_PER_GROUP {
            // Le groupe est plein : sa plus ancienne adresse éprouvée est rétrogradée.
            let old = self.entries.remove(*same_group.last().unwrap());
            self.demote(old);
        }
        if self.entries.len() >= MAX_ADDRS {
            self.make_room(true);
        }
        self.entries.insert(0, Entry::new(addr, true));
    }

    /// L'adresse n'a pas répondu : nouvel essai plus tard, de plus en plus espacé. Après
    /// `MAX_FAILURES` échecs de suite : retirée si elle n'a jamais répondu, sinon rétrogradée.
    pub fn mark_failed(&mut self, addr: SocketAddr) {
        let addr = canon(&addr);
        if let Some(i) = self.position(&addr) {
            let e = &mut self.entries[i];
            e.failures += 1;
            e.retry_at = Some(Instant::now() + RETRY_BASE * 2u32.pow(e.failures.min(8) - 1));
            if e.failures < MAX_FAILURES {
                return;
            }
            self.dirty = true;
            let mut e = self.entries.remove(i);
            if e.good {
                e.failures = 0;
                self.demote(e);
            }
        }
    }

    /// Remet une adresse éprouvée parmi les non éprouvées, dans la limite de son groupe
    /// (et sans doublon de la même machine) ; sinon elle est oubliée.
    fn demote(&mut self, mut e: Entry) {
        e.good = false;
        let g = group(&e.addr.ip());
        let ip = e.addr.ip();
        self.entries.retain(|x| x.good || x.addr.ip() != ip);
        let same_group = self
            .entries
            .iter()
            .filter(|x| !x.good && group(&x.addr.ip()) == g)
            .count();
        if same_group >= MAX_PER_GROUP {
            // Une adresse qui a déjà répondu vaut mieux qu'une adresse reçue par ouï-dire :
            // une non éprouvée du même groupe, au hasard, lui laisse la place.
            let gossip: Vec<usize> = (0..self.entries.len())
                .filter(|i| !self.entries[*i].good && group(&self.entries[*i].addr.ip()) == g)
                .collect();
            let pick = gossip[(random_u64(gossip.len() as u64) % gossip.len() as u64) as usize];
            self.entries.remove(pick);
        }
        self.entries.push(e);
    }

    /// Jusqu'à `n` adresses à essayer, les bonnes d'abord.
    pub fn candidates(&self, n: usize) -> Vec<SocketAddr> {
        let good = self.entries.iter().filter(|e| e.good);
        let rest = self.entries.iter().filter(|e| !e.good);
        good.chain(rest).map(|e| e.addr).take(n).collect()
    }

    /// Jusqu'à `n` adresses à essayer maintenant, au hasard, les bonnes d'abord. Celles que
    /// `skip` écarte et celles qui ont échoué il y a peu ne prennent la place de personne.
    pub fn pick(&self, n: usize, skip: impl Fn(&SocketAddr) -> bool) -> Vec<SocketAddr> {
        let now = Instant::now();
        let mut out = Vec::new();
        for good in [true, false] {
            let mut some: Vec<SocketAddr> = self
                .entries
                .iter()
                .filter(|e| e.good == good && e.retry_at.is_none_or(|t| t <= now))
                .map(|e| e.addr)
                .filter(|a| !skip(a))
                .collect();
            shuffle(&mut some);
            out.extend(some);
        }
        out.truncate(n);
        out
    }

    /// Jusqu'à `n` adresses au hasard à donner à `for_peer` : adresses privées seulement à un
    /// pair du même réseau privé, adresses locales seulement à un pair local.
    pub fn sample(&self, n: usize, for_peer: &SocketAddr) -> Vec<SocketAddr> {
        let peer_ip = for_peer.ip().to_canonical();
        let mut out: Vec<SocketAddr> = self
            .entries
            .iter()
            .map(|e| e.addr)
            .filter(|a| shareable(&a.ip(), &peer_ip))
            .collect();
        shuffle(&mut out);
        out.truncate(n);
        out
    }
}

pub struct BanList {
    path: PathBuf,
    /// (adresse ou préfixe, longueur du préfixe) → fin du bannissement (secondes Unix).
    /// IPv4 : l'adresse (/32). IPv6 : le /64, ou le /48 quand trop de /64 y sont bannis.
    until: HashMap<(IpAddr, u8), u64>,
}

fn secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Identifie une machine pour les limites par adresse : l'IPv4, ou le /64 en IPv6 (qu'une
/// seule machine contrôle en entier).
pub fn host(ip: IpAddr) -> IpAddr {
    prefix(ip, 64).0
}

/// Préfixe `/bits` de l'adresse : IPv4 toujours entière (/32), IPv6 tronquée.
fn prefix(ip: IpAddr, bits: u8) -> (IpAddr, u8) {
    match ip.to_canonical() {
        IpAddr::V6(v6) => (
            IpAddr::V6((u128::from(v6) & !(u128::MAX >> bits)).into()),
            bits,
        ),
        v4 => (v4, 32),
    }
}

impl BanList {
    pub fn load(path: &Path) -> BanList {
        let mut until = HashMap::new();
        if let Ok(text) = std::fs::read_to_string(path) {
            for line in text.lines().take(MAX_BANS) {
                let mut parts = line.split_whitespace();
                let (Some(key), Some(Ok(t))) = (parts.next(), parts.next().map(str::parse::<u64>))
                else {
                    continue;
                };
                let (ip, bits) = match key.split_once('/') {
                    Some((ip, bits)) => (ip.parse::<IpAddr>(), bits.parse::<u8>().unwrap_or(64)),
                    None => (key.parse::<IpAddr>(), 64),
                };
                if let Ok(ip) = ip {
                    until.insert(prefix(ip, if bits == 48 { 48 } else { 64 }), t);
                }
            }
        }
        BanList {
            path: path.to_path_buf(),
            until,
        }
    }

    pub fn len(&self) -> usize {
        self.until.len()
    }

    pub fn is_empty(&self) -> bool {
        self.until.is_empty()
    }

    /// Bannit `ip` (son /64 en IPv6) pour `BAN_TIME` ; sans effet sur une adresse locale.
    /// Plus de `MAX_V6_PER_48` /64 bannis dans un même /48 : le /48 entier est banni à leur
    /// place. Au-delà de `MAX_BANS`, les bannissements expirés puis les plus proches de leur
    /// fin partent (jamais pour re-bannir une adresse déjà bannie).
    pub fn ban(&mut self, ip: IpAddr, now: SystemTime) {
        if is_loopback(&ip) {
            return;
        }
        let now_s = secs(now);
        let end = secs(now + BAN_TIME);
        // Seuls les bannissements en cours comptent (regroupement en /48, limite).
        self.until.retain(|_, t| *t >= now_s);
        let mut key = prefix(ip, 64);
        if ip.to_canonical().is_ipv6() {
            let p48 = prefix(ip, 48);
            if self.until.contains_key(&p48) {
                key = p48;
            } else {
                let same_48: Vec<(IpAddr, u8)> = self
                    .until
                    .keys()
                    .filter(|k| k.1 == 64 && prefix(k.0, 48) == p48)
                    .copied()
                    .collect();
                if same_48.len() >= MAX_V6_PER_48 {
                    for k in same_48 {
                        self.until.remove(&k);
                    }
                    key = p48;
                }
            }
        }
        if !self.until.contains_key(&key) {
            if self.until.len() >= MAX_BANS {
                self.until.retain(|_, t| *t >= now_s);
            }
            while self.until.len() >= MAX_BANS {
                let soonest = *self.until.iter().min_by_key(|(_, t)| **t).unwrap().0;
                self.until.remove(&soonest);
            }
        }
        self.until.insert(key, end);
    }

    pub fn is_banned(&self, ip: IpAddr, now: SystemTime) -> bool {
        let now_s = secs(now);
        let active = |k: (IpAddr, u8)| self.until.get(&k).is_some_and(|t| *t >= now_s);
        if is_loopback(&ip) {
            return false;
        }
        active(prefix(ip, 64)) || (ip.to_canonical().is_ipv6() && active(prefix(ip, 48)))
    }

    /// Écrit les bannissements encore en cours.
    pub fn save(&self) -> io::Result<()> {
        let now = secs(SystemTime::now());
        let mut out = String::new();
        for ((ip, bits), t) in &self.until {
            if *t >= now {
                out.push_str(&format!("{ip}/{bits} {t}\n"));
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
                [11 + (i / 250) as u8, (i % 250) as u8 + 1, 0, 1],
                39735,
            )));
        }
        assert_eq!(book.len(), MAX_ADDRS);
        book.add(a("198.51.3.7:39735"));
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
    fn full_book_evicts_and_groups_are_capped() {
        let dir = temp_dir("evict");
        let mut book = AddrBook::load(&dir.join("peers.dat"));
        for i in 0..200u32 {
            book.add(SocketAddr::from((
                [198, 51, (i / 200) as u8, (i % 200) as u8 + 1],
                1,
            )));
        }
        assert_eq!(book.len(), MAX_PER_GROUP);
        for i in 0..2_000u32 {
            book.add(SocketAddr::from((
                [20 + (i / 200) as u8, (i % 200) as u8, 9, 9],
                1,
            )));
        }
        assert_eq!(book.len(), MAX_ADDRS);
        // Carnet plein : une nouvelle adresse remplace une ancienne, jamais une bonne.
        book.mark_good(a("21.5.9.9:1"));
        book.add(a("203.0.113.200:1"));
        assert_eq!(book.len(), MAX_ADDRS);
        assert!(book.candidates(MAX_ADDRS).contains(&a("203.0.113.200:1")));
        assert_eq!(book.candidates(1), vec![a("21.5.9.9:1")]);
        // Des milliers d'adresses « bonnes » ne font pas grossir le carnet.
        for i in 0..3_000u32 {
            let x = SocketAddr::from(([100 + (i / 250) as u8, (i % 250) as u8, 1, 1], 1));
            book.mark_good(x);
        }
        assert_eq!(book.len(), MAX_ADDRS);
        assert_eq!(book.good_len(), MAX_ADDRS);
        // Une adresse qui ne répond pas est retirée.
        for _ in 0..MAX_FAILURES {
            book.mark_failed(a("203.0.113.200:1"));
        }
        assert!(!book.candidates(MAX_ADDRS).contains(&a("203.0.113.200:1")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ipv4_mapped_addresses_are_canonical() {
        let dir = temp_dir("canon");
        let mut bans = BanList::load(&dir.join("banned.dat"));
        let now = SystemTime::now();
        bans.ban("::ffff:203.0.113.66".parse().unwrap(), now);
        assert!(bans.is_banned("203.0.113.66".parse().unwrap(), now));
        bans.ban("::ffff:127.0.0.1".parse().unwrap(), now);
        assert!(!bans.is_banned("127.0.0.1".parse().unwrap(), now));
        let mut book = AddrBook::load(&dir.join("peers.dat"));
        book.add(a("[::ffff:192.168.1.20]:1"));
        assert!(book.sample(10, &a("203.0.113.5:1")).is_empty());
        assert_eq!(
            book.sample(10, &a("[::ffff:192.168.1.9]:1")),
            vec![a("192.168.1.20:1")]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ipv6_bans_cover_the_64_and_are_bounded() {
        let dir = temp_dir("ban6");
        let mut bans = BanList::load(&dir.join("banned.dat"));
        let now = SystemTime::now();
        bans.ban("2001:db8::1".parse().unwrap(), now);
        assert!(bans.is_banned("2001:db8::ffff:2".parse().unwrap(), now));
        assert!(!bans.is_banned("2001:db8:0:1::1".parse().unwrap(), now));
        for i in 0..(MAX_BANS as u32 + 500) {
            bans.ban(
                std::net::IpAddr::from((0x0a00_0000u32 + i).to_be_bytes()),
                now,
            );
        }
        assert!(bans.len() <= MAX_BANS);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn good_addresses_capped_per_group() {
        let dir = temp_dir("goodgroup");
        let mut book = AddrBook::load(&dir.join("peers.dat"));
        for i in 0..50u32 {
            book.mark_good(SocketAddr::from(([198, 51, 0, i as u8 + 1], 1)));
        }
        assert_eq!(book.good_len(), MAX_GOOD_PER_GROUP);
        // Les plus récentes restent.
        assert_eq!(book.candidates(1), vec![a("198.51.0.50:1")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ban_list_pressure_stays_in_the_attacker_prefix() {
        let dir = temp_dir("ban48");
        let mut bans = BanList::load(&dir.join("banned.dat"));
        let now = SystemTime::now();
        let victim: std::net::IpAddr = "203.0.113.66".parse().unwrap();
        bans.ban(victim, now);
        // Des milliers de /64 d'un même /48 : un seul bannissement du /48.
        for i in 0..5_000u32 {
            let ip = std::net::Ipv6Addr::new(0x2001, 0xdb8, 0x77, i as u16, 0, 0, 0, 1);
            bans.ban(ip.into(), now);
        }
        assert!(bans.len() <= MAX_V6_PER_48 + 2);
        assert!(bans.is_banned("2001:db8:77:ffff::9".parse().unwrap(), now));
        assert!(bans.is_banned(victim, now));
        // Re-bannir une adresse déjà bannie ne fait partir personne.
        let before = bans.len();
        bans.ban(victim, now);
        assert_eq!(bans.len(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expired_bans_do_not_escalate() {
        let dir = temp_dir("expired");
        let mut bans = BanList::load(&dir.join("banned.dat"));
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        for i in 0..MAX_V6_PER_48 as u16 {
            bans.ban(
                std::net::Ipv6Addr::new(0x2001, 0xdb8, 5, i, 0, 0, 0, 1).into(),
                t,
            );
        }
        let later = t + BAN_TIME + Duration::from_secs(10);
        bans.ban("2001:db8:5:ff::1".parse().unwrap(), later);
        assert!(!bans.is_banned("2001:db8:5:fe::1".parse().unwrap(), later));
        assert!(bans.is_banned("2001:db8:5:ff::1".parse().unwrap(), later));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn proven_peers_are_demoted_not_dropped() {
        let dir = temp_dir("demote");
        let mut book = AddrBook::load(&dir.join("peers.dat"));
        // Une seule entrée éprouvée par machine, quel que soit le port.
        book.mark_good(a("198.51.0.1:1"));
        book.mark_good(a("198.51.0.1:2"));
        assert_eq!(book.good_len(), 1);
        assert_eq!(book.len(), 1);
        for i in 2..=(MAX_GOOD_PER_GROUP as u8 + 1) {
            book.mark_good(SocketAddr::from(([198, 51, 0, i], 1)));
        }
        assert_eq!(book.good_len(), MAX_GOOD_PER_GROUP);
        // La plus ancienne éprouvée du groupe est rétrogradée, toujours dans le carnet.
        assert!(book.candidates(100).contains(&a("198.51.0.1:2")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn demotion_respects_group_cap() {
        let dir = temp_dir("demotecap");
        let mut book = AddrBook::load(&dir.join("peers.dat"));
        for i in 0..600u32 {
            let x = SocketAddr::from(([198, 51, (i / 250) as u8, (i % 250) as u8], 1 + i as u16));
            book.mark_good(x);
            if i % 3 == 0 {
                for _ in 0..MAX_FAILURES {
                    book.mark_failed(x);
                }
            }
        }
        let in_group = book
            .candidates(MAX_ADDRS)
            .iter()
            .filter(|x| matches!(x.ip(), std::net::IpAddr::V4(v) if v.octets()[..2] == [198, 51]))
            .count();
        assert!(in_group <= MAX_PER_GROUP + MAX_GOOD_PER_GROUP, "{in_group}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn demoted_proven_peer_beats_gossip() {
        let dir = temp_dir("demotegossip");
        let mut book = AddrBook::load(&dir.join("peers.dat"));
        let proven = a("198.51.200.1:1");
        book.mark_good(proven);
        for i in 0..MAX_PER_GROUP as u8 {
            book.add(SocketAddr::from(([198, 51, 7, i], 1)));
        }
        for _ in 0..MAX_FAILURES {
            book.mark_failed(proven);
        }
        assert!(book.candidates(MAX_ADDRS).contains(&proven));
        assert_eq!(book.len(), MAX_PER_GROUP);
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

    #[test]
    fn short_outage_keeps_addresses() {
        let dir = temp_dir("outage");
        let mut book = AddrBook::load(&dir.join("peers.dat"));
        let (new, proven) = (a("198.51.0.1:1"), a("198.52.0.1:1"));
        book.add(new);
        book.mark_good(proven);
        for _ in 1..MAX_FAILURES {
            book.mark_failed(new);
            book.mark_failed(proven);
        }
        assert_eq!((book.len(), book.good_len()), (2, 1));
        // En attente : pas réessayées tout de suite ; une réponse efface les échecs.
        assert!(book.pick(10, |_| false).is_empty());
        book.mark_good(proven);
        assert_eq!(book.pick(10, |_| false), vec![proven]);
        book.mark_failed(proven);
        assert_eq!(book.good_len(), 1);
        book.mark_failed(new);
        assert_eq!(book.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skipped_addresses_do_not_hide_the_others() {
        let dir = temp_dir("pick");
        let mut book = AddrBook::load(&dir.join("peers.dat"));
        for i in 0..200u32 {
            book.add(SocketAddr::from(([20 + i as u8, 1, 1, 1], 443)));
        }
        let last = a("219.1.1.1:443");
        assert_eq!(book.pick(48, |x| *x != last), vec![last]);
        // Ordre au hasard : une adresse ajoutée en dernier finit par être proposée.
        assert!((0..200).any(|_| book.pick(48, |_| false).contains(&last)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
