//! Réseau entre nœuds : threads seulement (écoute, connexions sortantes, lecture et écriture
//! par pair, tenue). Toute la logique est dans `peerlogic` ; ici, aucune lecture ou écriture
//! réseau ne se fait verrou du nœud tenu.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use crate::addrbook::{group, host, is_local, is_relayed, relayed, AddrBook, BanList};
use crate::header::Hash256;
use crate::message::{read_message_max, MAX_PAYLOAD};
use crate::mining::LocalNode;
use crate::p2p::{write_net, NetMsg};
use crate::peerlogic::{Action, PeerId, Protocol, Timeouts};

/// Connexions entrantes au plus depuis une même adresse IP.
pub const MAX_PER_IP: usize = 4;
/// Places entrantes que les visiteurs d'un relais ne peuvent pas prendre.
pub const RELAY_SPARE: usize = 8;
/// Relais plein : un visiteur qui n'a rien apporté depuis ce délai laisse sa place à un nouveau.
const RELAY_GRACE: Duration = Duration::from_secs(600);
/// Attente entre deux visiteurs d'un relais : sans leur adresse, rien d'autre ne freine celui qui
/// revient sans cesse. Les suivants patientent dans la file du système.
const RELAY_PACE: Duration = Duration::from_millis(250);
/// Attente de plus par visiteur d'un relais pris en faute, et au plus en tout.
const RELAY_PENALTY: Duration = Duration::from_secs(1);
const RELAY_PENALTY_MAX: Duration = Duration::from_secs(10);
/// Messages en attente d'envoi au plus par pair ; au-delà, le pair est coupé.
pub const MAX_QUEUE: usize = 256;
const TICK: Duration = Duration::from_secs(1);
/// Les blocs minés ici sont annoncés au plus tard après ce délai.
const LOCAL_BLOCK_POLL: Duration = Duration::from_millis(200);
/// Délai au plus avant d'enregistrer un carnet d'adresses modifié.
const SAVE_EVERY: Duration = Duration::from_secs(60);
/// Taille au plus d'un message avant la fin de la poignée de main.
const MAX_GREETING: usize = 1_024;
/// Au-delà de cette taille, les messages sont décodés un par un, tous pairs confondus : une fois
/// décodé, un message peut occuper bien plus de mémoire que ses octets.
const DECODE_ALONE: usize = 64 * 1024;
/// Octets en attente d'envoi au plus par pair ; au-delà, le pair est coupé. Laisse passer un
/// bloc plein après `SERVE_AHEAD`, et les petites réponses.
pub const MAX_QUEUE_BYTES: usize = 12 * 1024 * 1024;
/// Une adresse sortante n'est réessayée qu'après ce délai.
const RETRY_AFTER: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Une écriture bloquée plus longtemps (pair qui ne lit plus) coupe la connexion.
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);

/// Nœuds de départ appelés au plus.
const MAX_SEEDS: usize = 2;

pub struct NetConfig {
    /// Nœuds publics de départ : appelés comme `peers`, mais jamais crus sur parole. Leur adresse
    /// vient du DNS ou du programme, pas de l'utilisateur.
    pub seeds: Vec<SocketAddr>,
    pub listen: Option<SocketAddr>,
    /// Écoute réservée au programme d'un relais, sur cette machine.
    pub relay: Option<SocketAddr>,
    /// N'appelle que `peers` : jamais une adresse apprise des autres.
    pub only_peers: bool,
    pub peers: Vec<SocketAddr>,
    pub max_inbound: usize,
    pub max_outbound: usize,
    pub data_dir: PathBuf,
    /// Délais du protocole (abaissés dans les tests).
    pub timeouts: Timeouts,
}

struct Conn {
    addr: SocketAddr,
    inbound: bool,
    /// Messages encodés à envoyer, et leur taille totale.
    tx: SyncSender<Vec<u8>>,
    queued: Arc<AtomicUsize>,
    /// Pour couper la connexion depuis un autre thread.
    stream: TcpStream,
    /// Heure de connexion (Unix).
    connected: u32,
    meter: Arc<Meter>,
}

/// Mesures d'une connexion, pour le RPC.
#[derive(Default)]
struct Meter {
    received: AtomicU64,
    sent: AtomicU64,
    greeting: OnceLock<Greeting>,
    best_known: Mutex<Option<Hash256>>,
}

/// Ce que le pair a dit de lui en arrivant : rien n'est vérifié.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Greeting {
    pub version: i32,
    pub agent: String,
    pub height: i32,
}

/// Un pair connecté, pour le RPC.
pub struct PeerDetails {
    pub id: PeerId,
    pub addr: SocketAddr,
    pub inbound: bool,
    /// Heure Unix.
    pub connected: u32,
    pub received: u64,
    pub sent: u64,
    pub greeting: Option<Greeting>,
    /// Meilleur en-tête qu'il nous a montré.
    pub best_known: Option<Hash256>,
}

/// Le nom vient d'un inconnu et finit souvent dans un terminal : lettres et ponctuation simple.
fn plain(agent: &str) -> String {
    let safe = |c: &char| c.is_ascii_alphanumeric() || " .,;-_/:?@()".contains(*c);
    agent.chars().filter(safe).collect()
}

/// Lecture qui compte ses octets.
struct Counted<'a>(TcpStream, &'a AtomicU64);

impl Read for Counted<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        self.1.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

type Conns = Arc<Mutex<HashMap<PeerId, Conn>>>;

/// Vue des pairs connectés, gardée par le nœud pour le RPC (ne tient pas le nœud).
#[derive(Clone)]
pub struct PeerView(Conns);

impl PeerView {
    /// (adresse, entrant) de chaque pair connecté, par ordre de connexion.
    pub fn peers(&self) -> Vec<(SocketAddr, bool)> {
        let conns = self.0.lock().unwrap();
        let mut ids: Vec<&PeerId> = conns.keys().collect();
        ids.sort_unstable();
        ids.into_iter()
            .map(|id| (conns[id].addr, conns[id].inbound))
            .collect()
    }

    /// Les mêmes, avec leurs mesures.
    pub fn details(&self) -> Vec<PeerDetails> {
        let conns = self.0.lock().unwrap();
        let mut out: Vec<PeerDetails> = conns
            .iter()
            .map(|(id, c)| PeerDetails {
                id: *id,
                addr: c.addr,
                inbound: c.inbound,
                connected: c.connected,
                received: c.meter.received.load(Ordering::Relaxed),
                sent: c.meter.sent.load(Ordering::Relaxed),
                greeting: c.meter.greeting.get().cloned(),
                best_known: *c.meter.best_known.lock().unwrap(),
            })
            .collect();
        out.sort_unstable_by_key(|p| p.id);
        out
    }

    pub fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

struct Shared {
    node: Arc<Mutex<LocalNode>>,
    /// Ordre des verrous : `proto` (qui prend celui du nœud), puis `conns`, puis `bans`.
    /// Jamais `conns` puis le nœud : le RPC copie la vue sous le verrou du nœud, puis le lâche.
    proto: Mutex<Protocol>,
    conns: Conns,
    bans: Mutex<BanList>,
    connecting: Mutex<HashSet<SocketAddr>>,
    next_id: AtomicU64,
    stop: AtomicBool,
    peers: Vec<SocketAddr>,
    only_peers: bool,
    listen: Option<SocketAddr>,
    /// Pas de nouveau visiteur du relais avant cet instant.
    relay_after: Mutex<Instant>,
    max_inbound: usize,
    max_outbound: usize,
    /// Tenu pendant le décodage et le traitement d'un gros message (pris avant `proto`).
    decoding: Mutex<()>,
    /// Fait échouer la création du thread de lecture (tests).
    #[cfg(test)]
    fail_spawn: AtomicBool,
}

pub struct NetHandle {
    shared: Arc<Shared>,
    local: Option<SocketAddr>,
    relay: Option<SocketAddr>,
}

/// Démarre l'écoute (si demandée), la tenue et les connexions sortantes.
pub fn start(cfg: NetConfig, node: Arc<Mutex<LocalNode>>) -> io::Result<NetHandle> {
    let listener = match cfg.listen {
        Some(a) => Some(TcpListener::bind(a)?),
        None => None,
    };
    let local = match &listener {
        Some(l) => Some(l.local_addr()?),
        None => None,
    };
    let relay = match cfg.relay {
        Some(a) if !a.ip().is_loopback() => {
            let why = "l'écoute du relais doit rester sur cette machine (127.0.0.1)";
            return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        }
        Some(_) if !cfg.only_peers => {
            // Sinon il appellerait des inconnus, qui verraient son adresse, ou lui-même par le relais.
            let why = "--relay-listen demande aussi --only-peers";
            return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        }
        Some(a) => Some(TcpListener::bind(a)?),
        None => None,
    };
    let relay_local = relay.as_ref().map(|l| l.local_addr()).transpose()?;
    let book = AddrBook::load(&cfg.data_dir.join("peers.dat"));
    let mut proto = Protocol::new(book, local);
    proto.timeouts = cfg.timeouts;
    proto.trusted = cfg.peers.iter().map(|a| a.ip().to_canonical()).collect();
    let conns: Conns = Arc::new(Mutex::new(HashMap::new()));
    {
        // Des pairs sont connus : l'un d'eux doit répondre avant que ce nœud mine, sinon il
        // commencerait une chaîne à part. Un nœud neuf attend sans limite.
        let mut n = node.lock().unwrap();
        n.peer_view = Some(PeerView(Arc::clone(&conns)));
        n.peer_wait = if !cfg.peers.is_empty() || !cfg.seeds.is_empty() {
            let fresh = n.utxo.height() == 0;
            Some((!fresh).then(|| Instant::now() + cfg.timeouts.peer_wait))
        } else if !cfg.only_peers && !proto.book.is_empty() {
            Some(Some(Instant::now() + cfg.timeouts.book_wait))
        } else {
            None
        };
    }
    // Une adresse de la maison compte comme sûre à elle seule : un DNS ne doit pas pouvoir en donner.
    // Ni remplir toutes les places : le carnet d'adresses doit pouvoir servir.
    let mut peers = cfg.peers;
    let usable = |a: &&SocketAddr| {
        let ip = a.ip().to_canonical();
        !crate::addrbook::is_home(&ip) && !ip.is_unspecified() && !ip.is_multicast()
    };
    peers.extend(cfg.seeds.iter().filter(usable).take(MAX_SEEDS));
    let shared = Arc::new(Shared {
        node,
        proto: Mutex::new(proto),
        conns,
        bans: Mutex::new(BanList::load(&cfg.data_dir.join("banned.dat"))),
        connecting: Mutex::new(HashSet::new()),
        next_id: AtomicU64::new(1),
        stop: AtomicBool::new(false),
        peers,
        only_peers: cfg.only_peers,
        relay_after: Mutex::new(Instant::now()),
        listen: local,
        max_inbound: cfg.max_inbound,
        max_outbound: cfg.max_outbound,
        decoding: Mutex::new(()),
        #[cfg(test)]
        fail_spawn: AtomicBool::new(false),
    });
    for (l, by_relay) in [(listener, false), (relay, true)] {
        let Some(l) = l else { continue };
        l.set_nonblocking(true)?;
        let sh = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("p2p-ecoute".into())
            .spawn(move || sh.accept_loop(l, by_relay))?;
    }
    let sh = Arc::clone(&shared);
    std::thread::Builder::new()
        .name("p2p-tenue".into())
        .spawn(move || sh.maintenance_loop())?;
    Ok(NetHandle {
        shared,
        local,
        relay: relay_local,
    })
}

impl NetHandle {
    /// Adresse d'écoute effective (port choisi par le système si 0 a été demandé).
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.local
    }

    /// Adresse d'écoute effective du relais.
    pub fn relay_addr(&self) -> Option<SocketAddr> {
        self.relay
    }

    pub fn peer_count(&self) -> usize {
        PeerView(Arc::clone(&self.shared.conns)).count()
    }

    /// (adresse, entrant) de chaque pair connecté, par ordre de connexion.
    pub fn peers(&self) -> Vec<(SocketAddr, bool)> {
        PeerView(Arc::clone(&self.shared.conns)).peers()
    }

    /// Arrête l'écoute et la tenue, coupe tous les pairs, enregistre carnet et bannissements.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        for c in self.shared.conns.lock().unwrap().values() {
            let _ = c.stream.shutdown(Shutdown::Both);
        }
        self.shared.save();
    }
}

impl Shared {
    fn stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn save(&self) {
        {
            let mut proto = self.proto.lock().unwrap();
            if let Err(e) = proto.book.save() {
                eprintln!("peers.dat : {e}");
            }
            proto.book.saved();
        }
        if let Err(e) = self.bans.lock().unwrap().save() {
            eprintln!("banned.dat : {e}");
        }
    }

    /// Exécute les actions du protocole. Appelé verrou `proto` tenu (ordre des envois
    /// conservé) mais jamais celui du nœud ; aucune écriture réseau ici, seulement des files.
    fn execute(&self, proto: &Protocol, acts: Vec<Action>) {
        for a in acts {
            match a {
                Action::Send(id, msg) => self.queue(id, msg),
                Action::Broadcast { msg, except } => {
                    let ids: Vec<PeerId> = self.conns.lock().unwrap().keys().copied().collect();
                    for id in ids {
                        if Some(id) != except && proto.peer(id).is_some_and(|p| p.handshake_done) {
                            self.queue(id, msg.clone());
                        }
                    }
                }
                Action::Disconnect(id) => self.cut(id),
                Action::Ban(id, reason) => self.ban(id, reason),
                Action::TipChanged => {
                    let h = crate::node::utxo_height();
                    eprintln!("nouvelle pointe : hauteur {h}");
                }
            }
        }
    }

    fn queue(&self, id: PeerId, msg: NetMsg) {
        let conns = self.conns.lock().unwrap();
        let Some(c) = conns.get(&id) else { return };
        let mut frame = Vec::new();
        if let Err(e) = write_net(&mut frame, &msg) {
            eprintln!("pair {} : {e}", c.addr);
            return;
        }
        // Compté avant l'envoi : le thread d'écriture peut le retirer aussitôt.
        let size = frame.len();
        let total = c.queued.fetch_add(size, Ordering::SeqCst) + size;
        let sent = if total > MAX_QUEUE_BYTES {
            Err(TrySendError::Full(frame))
        } else {
            c.tx.try_send(frame)
        };
        if sent.is_err() {
            c.queued.fetch_sub(size, Ordering::SeqCst);
        }
        match sent {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                eprintln!("pair {} : file d'envoi pleine, coupé", c.addr);
                let _ = c.stream.shutdown(Shutdown::Both);
            }
            Err(TrySendError::Disconnected(_)) => {
                let _ = c.stream.shutdown(Shutdown::Both);
            }
        }
    }

    fn cut(&self, id: PeerId) {
        if let Some(c) = self.conns.lock().unwrap().get(&id) {
            let _ = c.stream.shutdown(Shutdown::Both);
        }
    }

    fn ban(&self, id: PeerId, reason: &str) {
        let addr = self.conns.lock().unwrap().get(&id).map(|c| c.addr);
        if let Some(addr) = addr.filter(|a| is_relayed(&a.ip())) {
            // Son adresse est inventée : le relais entier ralentit un peu, personne n'est exclu.
            let now = Instant::now();
            let mut after = self.relay_after.lock().unwrap();
            *after = ((*after).max(now) + RELAY_PENALTY).min(now + RELAY_PENALTY_MAX);
            eprintln!("visiteur du relais {addr} coupé : {reason}");
        } else if let Some(addr) = addr {
            let mut bans = self.bans.lock().unwrap();
            bans.ban(addr.ip(), SystemTime::now());
            if let Err(e) = bans.save() {
                eprintln!("banned.dat : {e}");
            }
            eprintln!("pair {addr} banni : {reason}");
        }
        self.cut(id);
        // Ses autres connexions aussi.
        let conns = self.conns.lock().unwrap();
        let bans = self.bans.lock().unwrap();
        for c in conns.values() {
            if bans.is_banned(c.addr.ip(), SystemTime::now()) {
                let _ = c.stream.shutdown(Shutdown::Both);
            }
        }
    }

    /// Refuse une connexion entrante : IP bannie, trop depuis cette IP, ou plus de place. Quand
    /// tout est pris, une connexion muette laisse la sienne ; sinon, le réseau (/16, /32 en IPv6) qui occupe le plus de places en rend une.
    fn admit(&self, addr: &SocketAddr) -> Result<(), &'static str> {
        if self
            .bans
            .lock()
            .unwrap()
            .is_banned(addr.ip(), SystemTime::now())
        {
            return Err("banni");
        }
        let proto = self.proto.lock().unwrap();
        let conns = self.conns.lock().unwrap();
        let inbound: Vec<&Conn> = conns.values().filter(|c| c.inbound).collect();
        if is_relayed(&addr.ip()) {
            let theirs = |c: &Conn| c.inbound && is_relayed(&c.addr.ip());
            let ids: Vec<PeerId> = conns
                .iter()
                .filter(|(_, c)| theirs(c))
                .map(|(id, _)| *id)
                .collect();
            let room = self.max_inbound.saturating_sub(RELAY_SPARE).max(1);
            if ids.len() >= room || inbound.len() >= self.max_inbound {
                let now = Instant::now();
                let out = proto.silent(&ids, now);
                let Some(out) = out.or_else(|| proto.idle(&ids, now, RELAY_GRACE)) else {
                    return Err("trop de visiteurs du relais");
                };
                drop(conns);
                drop(proto);
                self.forget(out);
            }
            return Ok(());
        }
        let ip = host(addr.ip());
        if inbound.iter().filter(|c| host(c.addr.ip()) == ip).count() >= MAX_PER_IP {
            return Err("trop de connexions depuis cette adresse");
        }
        if inbound.len() < self.max_inbound {
            return Ok(());
        }
        let mut groups: HashMap<(bool, u32), Vec<PeerId>> = HashMap::new();
        for (id, c) in conns.iter().filter(|(_, c)| c.inbound) {
            if !is_local(&c.addr.ip()) {
                groups.entry(group(&c.addr.ip())).or_default().push(*id);
            }
        }
        // Les connexions muettes d'abord, d'où qu'elles viennent.
        let public: Vec<PeerId> = groups.values().flatten().copied().collect();
        if let Some(out) = proto.silent(&public, Instant::now()) {
            drop(conns);
            drop(proto);
            self.forget(out);
            return Ok(());
        }
        let own = groups.get(&group(&addr.ip())).map_or(0, Vec::len);
        let Some(largest) = groups.values().max_by_key(|ids| ids.len()) else {
            return Err("trop de pairs entrants");
        };
        if !is_local(&addr.ip()) && largest.len() < own + 2 {
            return Err("trop de pairs entrants");
        }
        let out = proto.least_useful(largest).unwrap();
        drop(conns);
        drop(proto);
        self.forget(out);
        Ok(())
    }

    /// `by_relay` : les visiteurs semblent tous venir de cette machine, chacun reçoit une adresse
    /// inventée qui en fait un inconnu.
    fn accept_loop(self: Arc<Self>, listener: TcpListener, by_relay: bool) {
        while !self.stopping() {
            if by_relay && Instant::now() < *self.relay_after.lock().unwrap() {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            match listener.accept() {
                Ok((s, mut addr)) => {
                    if by_relay {
                        addr = relayed(self.next_id.load(Ordering::SeqCst), addr.port());
                        let mut after = self.relay_after.lock().unwrap();
                        *after = (*after).max(Instant::now() + RELAY_PACE);
                    }
                    if let Err(why) = self.admit(&addr) {
                        eprintln!("entrant {addr} refusé : {why}");
                        let _ = s.shutdown(Shutdown::Both);
                        continue;
                    }
                    if let Err(e) = Arc::clone(&self).register(s, addr, true) {
                        eprintln!("entrant {addr} : {e}");
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                Err(e) => {
                    eprintln!("écoute P2P : {e}");
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        }
    }

    /// Enregistre une connexion établie et démarre ses threads de lecture et d'écriture.
    fn register(
        self: Arc<Self>,
        stream: TcpStream,
        addr: SocketAddr,
        inbound: bool,
    ) -> io::Result<()> {
        stream.set_nonblocking(false)?;
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
        let reader = stream.try_clone()?;
        let writer = stream.try_clone()?;
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = sync_channel(MAX_QUEUE);
        let queued = Arc::new(AtomicUsize::new(0));
        let meter = Arc::new(Meter::default());
        self.conns.lock().unwrap().insert(
            id,
            Conn {
                addr,
                inbound,
                tx,
                queued: Arc::clone(&queued),
                stream,
                connected: crate::consensus::now(),
                meter: Arc::clone(&meter),
            },
        );
        let started = self.start_threads(id, addr, inbound, queued, meter, rx, reader, writer);
        if started.is_err() {
            // Sans thread de lecture, personne d'autre ne libérerait la place.
            self.forget(id);
        }
        started
    }

    #[allow(clippy::too_many_arguments)]
    fn start_threads(
        self: &Arc<Self>,
        id: PeerId,
        addr: SocketAddr,
        inbound: bool,
        queued: Arc<AtomicUsize>,
        meter: Arc<Meter>,
        rx: Receiver<Vec<u8>>,
        reader: TcpStream,
        writer: TcpStream,
    ) -> io::Result<()> {
        let (waiting, sent) = (Arc::clone(&queued), Arc::clone(&meter));
        std::thread::Builder::new()
            .name(format!("p2p-ecr-{id}"))
            .spawn(move || write_loop(rx, writer, waiting, sent))?;
        {
            let mut proto = self.proto.lock().unwrap();
            let acts = proto.on_connected(&self.node, id, addr, inbound, Instant::now());
            proto.set_queue_meter(id, queued);
            self.execute(&proto, acts);
        }
        #[cfg(test)]
        if self.fail_spawn.load(Ordering::SeqCst) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let sh = Arc::clone(self);
        std::thread::Builder::new()
            .name(format!("p2p-lec-{id}"))
            .spawn(move || sh.read_loop(id, reader, meter))?;
        Ok(())
    }

    /// Ferme et oublie une connexion.
    fn forget(&self, id: PeerId) {
        let c = self.conns.lock().unwrap().remove(&id);
        if let Some(c) = c {
            let _ = c.stream.shutdown(Shutdown::Both);
        }
        self.proto.lock().unwrap().on_disconnected(&self.node, id);
    }

    /// Une connexion sortante a échoué (voir `Protocol::on_connect_failed`).
    fn on_connect_error(&self, a: SocketAddr, e: &io::Error) {
        eprintln!("sortant {a} : {e}");
        self.proto
            .lock()
            .unwrap()
            .on_connect_failed(a, Instant::now());
    }

    fn read_loop(self: Arc<Self>, id: PeerId, stream: TcpStream, meter: Arc<Meter>) {
        let mut r = BufReader::new(Counted(stream, &meter.received));
        let magic = crate::params::chain().magic;
        let (mut version, mut verack) = (false, false);
        loop {
            let max = if version && verack {
                MAX_PAYLOAD
            } else {
                MAX_GREETING
            };
            let read = read_message_max(&mut r, magic, max);
            let _alone = match &read {
                Ok((_, payload)) if payload.len() > DECODE_ALONE => {
                    Some(self.decoding.lock().unwrap())
                }
                _ => None,
            };
            match read.map(|(command, payload)| NetMsg::decode(&command, &payload)) {
                Ok(Ok(msg)) => {
                    if let NetMsg::Version(v) = &msg {
                        version = true;
                        meter.greeting.get_or_init(|| Greeting {
                            version: v.version,
                            agent: plain(&v.user_agent),
                            height: v.start_height,
                        });
                    }
                    verack |= matches!(msg, NetMsg::Verack);
                    if let NetMsg::Headers(hs) = &msg {
                        crate::peerlogic::prove(&self.node, hs);
                    }
                    let mut proto = self.proto.lock().unwrap();
                    let acts = proto.on_message(&self.node, id, msg, Instant::now());
                    *meter.best_known.lock().unwrap() = proto.best_known(id);
                    self.execute(&proto, acts);
                }
                Ok(Err(m)) => {
                    let proto = self.proto.lock().unwrap();
                    self.execute(&proto, vec![Action::Ban(id, m.0)]);
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                    // Cadre invalide (magic, taille, somme de contrôle).
                    let proto = self.proto.lock().unwrap();
                    self.execute(&proto, vec![Action::Ban(id, "bad-frame")]);
                    break;
                }
                Err(_) => break,
            }
        }
        self.forget(id);
    }

    fn maintenance_loop(self: Arc<Self>) {
        let mut last_tick = Instant::now();
        let mut last_save = Instant::now();
        let mut tried: HashMap<SocketAddr, Instant> = HashMap::new();
        self.connect_more(&mut tried);
        while !self.stopping() {
            std::thread::sleep(LOCAL_BLOCK_POLL);
            {
                let mut proto = self.proto.lock().unwrap();
                let acts = proto.on_local_block(&self.node);
                self.execute(&proto, acts);
                let acts = proto.serve_pending(&self.node);
                self.execute(&proto, acts);
            }
            if last_tick.elapsed() >= TICK {
                last_tick = Instant::now();
                {
                    let mut proto = self.proto.lock().unwrap();
                    let acts = proto.on_tick(&self.node, Instant::now());
                    self.execute(&proto, acts);
                }
                self.connect_more(&mut tried);
            }
            let (dirty, new_good) = {
                let book = &self.proto.lock().unwrap().book;
                (book.is_dirty(), book.has_new_good())
            };
            // Un pair éprouvé de plus : enregistré vite, le programme peut être arrêté net.
            if (dirty && last_save.elapsed() >= SAVE_EVERY)
                || (new_good && last_save.elapsed() >= TICK)
            {
                last_save = Instant::now();
                self.save();
            }
        }
    }

    /// Connexions sortantes jusqu'à `max_outbound` : les `--peer` d'abord, puis le carnet.
    fn connect_more(self: &Arc<Self>, tried: &mut HashMap<SocketAddr, Instant>) {
        tried.retain(|_, at| at.elapsed() < RETRY_AFTER);
        let (outbound, connected): (usize, HashSet<SocketAddr>) = {
            let conns = self.conns.lock().unwrap();
            (
                conns.values().filter(|c| !c.inbound).count(),
                conns.values().map(|c| c.addr).collect(),
            )
        };
        let connecting = self.connecting.lock().unwrap().len();
        let mut room = self.max_outbound.saturating_sub(outbound + connecting);
        if room == 0 {
            return;
        }
        let now = SystemTime::now();
        let mut cands = self.peers.clone();
        if !self.only_peers {
            let proto = self.proto.lock().unwrap();
            let bans = self.bans.lock().unwrap();
            cands.extend(proto.book.pick(4 * self.max_outbound + 16, |a| {
                connected.contains(a) || tried.contains_key(a) || bans.is_banned(a.ip(), now)
            }));
        }
        for a in cands {
            if room == 0 {
                break;
            }
            if connected.contains(&a)
                || tried.contains_key(&a)
                || Some(a) == self.listen
                || self.bans.lock().unwrap().is_banned(a.ip(), now)
                || !self.connecting.lock().unwrap().insert(a)
            {
                continue;
            }
            tried.insert(a, Instant::now());
            room -= 1;
            let sh = Arc::clone(self);
            let spawned = std::thread::Builder::new()
                .name("p2p-connexion".into())
                .spawn(move || {
                    match TcpStream::connect_timeout(&a, CONNECT_TIMEOUT) {
                        Ok(s) if !sh.stopping() => {
                            if let Err(e) = Arc::clone(&sh).register(s, a, false) {
                                eprintln!("sortant {a} : {e}");
                            }
                        }
                        Ok(_) => {}
                        Err(e) => sh.on_connect_error(a, &e),
                    }
                    sh.connecting.lock().unwrap().remove(&a);
                });
            if spawned.is_err() {
                self.connecting.lock().unwrap().remove(&a);
            }
        }
    }
}

fn write_loop(
    rx: Receiver<Vec<u8>>,
    stream: TcpStream,
    queued: Arc<AtomicUsize>,
    meter: Arc<Meter>,
) {
    let mut w = &stream;
    while let Ok(frame) = rx.recv() {
        let ok = w.write_all(&frame).is_ok();
        queued.fetch_sub(frame.len(), Ordering::SeqCst);
        if !ok {
            break;
        }
        meter.sent.fetch_add(frame.len() as u64, Ordering::Relaxed);
    }
    let _ = stream.shutdown(Shutdown::Both);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chainstate::testutil::{g, grow, temp_dir};
    use crate::mining::{LocalNode, LocalTemplateSource, TemplateSource};
    use crate::node::open_node;
    use crate::p2p::{write_net, Inv, InvKind, NetMsg, VersionMsg, PROTOCOL_VERSION, SERVICES};
    use crate::peerlogic::Timeouts;
    use std::io::Read;
    use std::net::{SocketAddr, TcpStream};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    struct TestNode {
        node: Arc<Mutex<LocalNode>>,
        dir: PathBuf,
    }

    impl Drop for TestNode {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn test_node(name: &str, blocks: usize) -> TestNode {
        let dir = temp_dir(&format!("net-{name}"));
        let mut n = open_node(&dir).unwrap();
        if blocks > 0 {
            grow(&mut n, g(), blocks, 1);
        }
        TestNode {
            node: Arc::new(Mutex::new(n)),
            dir,
        }
    }

    fn cfg(t: &TestNode, listen: bool, peers: Vec<SocketAddr>) -> NetConfig {
        NetConfig {
            seeds: Vec::new(),
            listen: listen.then(|| "127.0.0.1:0".parse().unwrap()),
            relay: None,
            only_peers: false,
            peers,
            max_inbound: 32,
            max_outbound: 8,
            data_dir: t.dir.clone(),
            timeouts: Timeouts::default(),
        }
    }

    fn tip(t: &TestNode) -> [u8; 32] {
        t.node.lock().unwrap().utxo.tip()
    }

    /// Attend la fermeture de la connexion (fin de flux ou erreur autre qu'un délai).
    fn closed_within(s: &mut TcpStream, d: Duration) -> bool {
        s.set_read_timeout(Some(d)).unwrap();
        let mut buf = [0u8; 4096];
        let end = Instant::now() + d;
        while Instant::now() < end {
            match s.read(&mut buf) {
                Ok(0) => return true,
                Ok(_) => continue,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    return false
                }
                Err(_) => return true,
            }
        }
        false
    }

    #[test]
    fn two_nodes_sync_over_loopback() {
        let b = test_node("sync-b", 30);
        let hb = start(cfg(&b, true, vec![]), Arc::clone(&b.node)).unwrap();
        let a = test_node("sync-a", 0);
        let ha = start(
            cfg(&a, false, vec![hb.local_addr().unwrap()]),
            Arc::clone(&a.node),
        )
        .unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while tip(&a) != tip(&b) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(tip(&a), tip(&b));
        assert_eq!(a.node.lock().unwrap().utxo.height(), 30);
        assert_eq!(ha.peers(), vec![(hb.local_addr().unwrap(), false)]);
        assert_eq!(hb.peer_count(), 1);
        assert!(hb.peers()[0].1, "pair entrant chez B");
        let ask = |t: &TestNode| {
            crate::mining::dispatch_rpc("getpeerinfo", &serde_json::json!([]), &t.node).unwrap()[0]
                .take()
        };
        let (seen, back) = (ask(&a), ask(&b));
        assert_eq!(seen["subver"], crate::p2p::USER_AGENT);
        assert_eq!(seen["version"], PROTOCOL_VERSION);
        assert_eq!(
            (&seen["startingheight"], &back["startingheight"]),
            (&30.into(), &0.into())
        );
        assert_eq!(
            (&seen["synced_headers"], &seen["synced_blocks"]),
            (&30.into(), &30.into())
        );
        assert_eq!(
            (&seen["inbound"], &back["inbound"]),
            (&false.into(), &true.into())
        );
        let now = crate::consensus::now() as u64;
        assert!((now - 20..=now).contains(&seen["conntime"].as_u64().unwrap()));
        // 30 blocs sont passés de B vers A ; ce que l'un a reçu, l'autre l'a envoyé.
        assert!(seen["bytesrecv"].as_u64().unwrap() > 30 * 200, "{seen}");
        wait_until("mêmes octets", Duration::from_secs(5), || {
            let (x, y) = (ask(&a), ask(&b));
            x["bytesrecv"] == y["bytessent"] && y["bytesrecv"] == x["bytessent"]
        });
        ha.stop();
        hb.stop();
    }

    #[test]
    fn peer_names_are_safe_to_print() {
        assert_eq!(plain("/BDLXS:1.5.1/ (x_y)"), "/BDLXS:1.5.1/ (x_y)");
        assert_eq!(plain("/a\x1b[31m\n\"é<b>/"), "/a31mb/");
    }

    /// Un DNS détourné ne doit donner ni confiance, ni nœud « de la maison ».
    #[test]
    fn seeds_are_called_but_never_trusted() {
        let t = test_node("seeds", 0);
        let public: SocketAddr = "203.0.113.9:39735".parse().unwrap();
        let seeds = vec![
            "192.168.1.9:39735".parse().unwrap(),
            public,
            "127.0.0.1:39735".parse().unwrap(),
            "0.0.0.0:39735".parse().unwrap(),
            "198.51.100.7:39735".parse().unwrap(),
            "192.0.2.7:39735".parse().unwrap(),
        ];
        let conf = NetConfig {
            seeds,
            ..cfg(&t, false, vec![])
        };
        let h = start(conf, Arc::clone(&t.node)).unwrap();
        let second = "198.51.100.7:39735".parse().unwrap();
        assert_eq!(h.shared.peers, vec![public, second]);
        assert!(h.shared.proto.lock().unwrap().trusted.is_empty());
        // Nœud neuf : pas de minage avant d'avoir joint le réseau.
        assert_eq!(t.node.lock().unwrap().peer_wait, Some(None));
        h.stop();
    }

    #[test]
    fn inbound_limit_per_ip() {
        let b = test_node("perip", 0);
        let hb = start(cfg(&b, true, vec![]), Arc::clone(&b.node)).unwrap();
        let addr = hb.local_addr().unwrap();
        let mut conns: Vec<TcpStream> = (0..5).map(|_| TcpStream::connect(addr).unwrap()).collect();
        let mut fifth = conns.pop().unwrap();
        assert!(
            closed_within(&mut fifth, Duration::from_secs(2)),
            "5e fermée"
        );
        for c in &mut conns {
            assert!(
                !closed_within(c, Duration::from_millis(300)),
                "4 premières gardées"
            );
        }
        assert_eq!(hb.peer_count(), MAX_PER_IP);
        hb.stop();
    }

    #[test]
    fn silent_handshake_closed() {
        let b = test_node("silent", 0);
        let mut c = cfg(&b, true, vec![]);
        c.timeouts.handshake = Duration::from_secs(1);
        let hb = start(c, Arc::clone(&b.node)).unwrap();
        let mut s = TcpStream::connect(hb.local_addr().unwrap()).unwrap();
        let t0 = Instant::now();
        assert!(closed_within(&mut s, Duration::from_secs(5)));
        let took = t0.elapsed();
        assert!(took >= Duration::from_millis(900), "{took:?}");
        assert!(took < Duration::from_secs(4), "{took:?}");
        hb.stop();
    }

    #[test]
    fn stratum_keeps_serving_without_peers() {
        // Le nœud a déjà une chaîne : pair injoignable, il reprend le minage après l'attente.
        let t = test_node("nopeer", 5);
        // Port 1 sur la boucle locale : connexion refusée.
        let mut c = cfg(&t, false, vec!["127.0.0.1:1".parse().unwrap()]);
        c.timeouts.peer_wait = Duration::from_millis(500);
        let h = start(c, Arc::clone(&t.node)).unwrap();
        let mut src = LocalTemplateSource::new(Arc::clone(&t.node));
        assert!(src.get_block_template().is_err());
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(src.get_block_template().unwrap().height, 6);
        assert_eq!(h.peer_count(), 0);
        h.stop();
    }

    #[test]
    fn node_lock_not_held_during_io() {
        let b = test_node("nolock", 30);
        let hb = start(cfg(&b, true, vec![]), Arc::clone(&b.node)).unwrap();
        let hashes: Vec<[u8; 32]> = {
            let n = b.node.lock().unwrap();
            (1..=30)
                .map(|h| n.tree.active_hash_at(h).unwrap())
                .collect()
        };
        let mut s = TcpStream::connect(hb.local_addr().unwrap()).unwrap();
        // Poignée de main, puis des demandes de blocs en masse sans jamais lire les réponses.
        let flood = std::thread::spawn(move || {
            let v = NetMsg::Version(VersionMsg {
                version: PROTOCOL_VERSION,
                services: SERVICES,
                timestamp: 1_800_000_000,
                addr_from: None,
                nonce: 7,
                user_agent: "/test/".into(),
                start_height: 0,
                relay: true,
            });
            write_net(&mut s, &v).unwrap();
            write_net(&mut s, &NetMsg::Verack).unwrap();
            let gd = NetMsg::GetData(
                hashes
                    .iter()
                    .map(|h| Inv {
                        kind: InvKind::Block,
                        hash: *h,
                    })
                    .collect(),
            );
            for _ in 0..5_000 {
                if write_net(&mut s, &gd).is_err() {
                    break;
                }
            }
            s
        });
        let mut src = LocalTemplateSource::new(Arc::clone(&b.node));
        let end = Instant::now() + Duration::from_secs(3);
        let mut worst = Duration::ZERO;
        while Instant::now() < end {
            let t0 = Instant::now();
            src.get_block_template().unwrap();
            worst = worst.max(t0.elapsed());
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(worst < Duration::from_secs(1), "template en {worst:?}");
        let _s = flood.join().unwrap();
        // Le pair qui ne lit plus a été coupé (file d'envoi pleine).
        let end = Instant::now() + Duration::from_secs(5);
        while hb.peer_count() > 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(hb.peer_count(), 0);
        hb.stop();
    }

    /// Client brut qui a fini la poignée de main et ne lit plus rien ensuite.
    fn raw_peer(to: SocketAddr, nonce: u64) -> TcpStream {
        let mut s = TcpStream::connect(to).unwrap();
        let v = NetMsg::Version(VersionMsg {
            version: PROTOCOL_VERSION,
            services: SERVICES,
            timestamp: 1_800_000_000,
            addr_from: None,
            nonce,
            user_agent: "/test/".into(),
            start_height: 0,
            relay: true,
        });
        write_net(&mut s, &v).unwrap();
        write_net(&mut s, &NetMsg::Verack).unwrap();
        s
    }

    fn wait_until(what: &str, d: Duration, mut ok: impl FnMut() -> bool) {
        let end = Instant::now() + d;
        while !ok() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Fait passer tous les pairs connectés pour des machines d'adresses `ip(i)`.
    fn pretend(h: &NetHandle, ip: impl Fn(u16) -> std::net::IpAddr) {
        let mut conns = h.shared.conns.lock().unwrap();
        for (i, c) in conns.values_mut().enumerate() {
            c.addr = SocketAddr::new(ip(i as u16), 50_000 + i as u16);
        }
    }

    #[test]
    fn peer_that_never_reads_cannot_fill_memory() {
        let b = test_node("fullqueue", 0);
        let hb = start(cfg(&b, true, vec![]), Arc::clone(&b.node)).unwrap();
        let _s = raw_peer(hb.local_addr().unwrap(), 7);
        wait_until("connexion", Duration::from_secs(5), || hb.peer_count() == 1);
        let id = *hb.shared.conns.lock().unwrap().keys().next().unwrap();
        // Messages de 1,8 Mo : bien avant 256 messages, la mémoire occupée est trop grande.
        let big = NetMsg::NotFound(vec![
            Inv {
                kind: InvKind::Tx,
                hash: [1; 32],
            };
            50_000
        ]);
        for _ in 0..20 {
            hb.shared.queue(id, big.clone());
        }
        wait_until("pair coupé", Duration::from_secs(3), || {
            hb.peer_count() == 0
        });
        hb.stop();
    }

    #[test]
    fn ban_closes_every_connection_of_the_machine() {
        let b = test_node("banall", 0);
        let hb = start(cfg(&b, true, vec![]), Arc::clone(&b.node)).unwrap();
        let _s: Vec<TcpStream> = (0..3)
            .map(|i| raw_peer(hb.local_addr().unwrap(), 100 + i))
            .collect();
        wait_until("connexions", Duration::from_secs(5), || {
            hb.peer_count() == 3
        });
        pretend(&hb, |_| "203.0.113.5".parse().unwrap());
        let id = *hb.shared.conns.lock().unwrap().keys().next().unwrap();
        hb.shared.ban(id, "test");
        wait_until("toutes coupées", Duration::from_secs(3), || {
            hb.peer_count() == 0
        });
        hb.stop();
    }

    #[test]
    fn ipv6_connections_are_counted_per_64() {
        let b = test_node("perip6", 0);
        let hb = start(cfg(&b, true, vec![]), Arc::clone(&b.node)).unwrap();
        let _s: Vec<TcpStream> = (0..MAX_PER_IP as u64)
            .map(|i| raw_peer(hb.local_addr().unwrap(), 100 + i))
            .collect();
        wait_until("connexions", Duration::from_secs(5), || {
            hb.peer_count() == MAX_PER_IP
        });
        pretend(&hb, |i| {
            std::net::Ipv6Addr::new(0x2001, 0xdb8, 1, 1, 0, 0, 0, i + 1).into()
        });
        let same: SocketAddr = "[2001:db8:1:1::ffff]:9".parse().unwrap();
        let other: SocketAddr = "[2001:db8:1:2::1]:9".parse().unwrap();
        assert!(hb.shared.admit(&same).is_err());
        assert!(hb.shared.admit(&other).is_ok());
        hb.stop();
    }

    #[test]
    fn failed_thread_frees_the_slot() {
        let b = test_node("failspawn", 0);
        let hb = start(cfg(&b, true, vec![]), Arc::clone(&b.node)).unwrap();
        hb.shared.fail_spawn.store(true, Ordering::SeqCst);
        let mut s = TcpStream::connect(hb.local_addr().unwrap()).unwrap();
        assert!(closed_within(&mut s, Duration::from_secs(3)));
        // La coupure est visible un instant avant la fin du nettoyage.
        wait_until("place libérée", Duration::from_secs(5), || {
            hb.peer_count() == 0 && hb.shared.proto.lock().unwrap().peer_count() == 0
        });
        hb.stop();
    }

    #[test]
    fn local_outage_does_not_empty_the_book() {
        let t = test_node("outage", 0);
        let h = start(cfg(&t, false, vec![]), Arc::clone(&t.node)).unwrap();
        let a: SocketAddr = "198.51.100.7:39735".parse().unwrap();
        // Carnet hors de portée de la boucle de connexion : adresse tout de suite en attente.
        let len = || h.shared.proto.lock().unwrap().book.len();
        h.shared.proto.lock().unwrap().book.add(a);
        for _ in 0..20 {
            h.shared
                .on_connect_error(a, &io::ErrorKind::NetworkUnreachable.into());
            // Aucun pair connecté : rien ne dit que la faute est au pair.
            h.shared
                .on_connect_error(a, &io::ErrorKind::TimedOut.into());
        }
        assert_eq!(len(), 1);
        h.stop();
    }

    #[test]
    fn servers_that_are_not_nodes_are_forgotten() {
        // Accepte la connexion TCP puis la ferme : ce n'est pas un nœud.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        let t = test_node("notanode", 0);
        let h = start(cfg(&t, false, vec![]), Arc::clone(&t.node)).unwrap();
        h.shared.proto.lock().unwrap().book.add(a);
        std::thread::spawn(move || {
            for s in l.incoming().take(1) {
                drop(s);
            }
        });
        wait_until("échec compté", Duration::from_secs(5), || {
            let proto = h.shared.proto.lock().unwrap();
            // Toujours dans le carnet, mais plus proposée pour l'instant.
            proto.book.len() == 1 && proto.book.pick(10, |_| false).is_empty()
        });
        h.stop();
    }

    #[test]
    fn good_peer_is_saved_without_a_clean_stop() {
        let b = test_node("savepeer-b", 0);
        let hb = start(cfg(&b, true, vec![]), Arc::clone(&b.node)).unwrap();
        let to = hb.local_addr().unwrap();
        let a = test_node("savepeer-a", 0);
        let ha = start(cfg(&a, false, vec![to]), Arc::clone(&a.node)).unwrap();
        let file = a.dir.join("peers.dat");
        wait_until("peers.dat écrit", Duration::from_secs(5), || {
            std::fs::read_to_string(&file).is_ok_and(|t| t.contains(&to.to_string()))
        });
        ha.stop();
        hb.stop();
    }

    #[test]
    fn no_template_before_a_first_peer_answers() {
        // Pair configuré mais injoignable, nœud neuf : miner ici créerait une chaîne à part.
        let t = test_node("waitpeer", 0);
        let h = start(
            cfg(&t, false, vec!["127.0.0.1:1".parse().unwrap()]),
            Arc::clone(&t.node),
        )
        .unwrap();
        let mut src = LocalTemplateSource::new(Arc::clone(&t.node));
        assert!(src.get_block_template().is_err());
        let info =
            crate::mining::dispatch_rpc("getblockchaininfo", &serde_json::json!([]), &t.node)
                .unwrap();
        assert_eq!(info["initialblockdownload"], true);
        h.stop();
        // Le pair répond : le minage commence.
        let b = test_node("waitpeer-b", 0);
        let hb = start(cfg(&b, true, vec![]), Arc::clone(&b.node)).unwrap();
        let a = test_node("waitpeer-a", 0);
        let ha = start(
            cfg(&a, false, vec![hb.local_addr().unwrap()]),
            Arc::clone(&a.node),
        )
        .unwrap();
        let mut src = LocalTemplateSource::new(Arc::clone(&a.node));
        wait_until("template", Duration::from_secs(5), || {
            src.get_block_template().is_ok()
        });
        ha.stop();
        hb.stop();
    }

    #[test]
    fn only_a_peer_of_the_same_network_proves_a_failure() {
        let b = test_node("reach", 0);
        let hb = start(cfg(&b, true, vec![]), Arc::clone(&b.node)).unwrap();
        let _s = raw_peer(hb.local_addr().unwrap(), 7);
        wait_until("poignée de main", Duration::from_secs(5), || {
            hb.shared.proto.lock().unwrap().ready_count() == 1
        });
        let public: SocketAddr = "198.51.100.7:39735".parse().unwrap();
        let local: SocketAddr = "127.0.0.1:9".parse().unwrap();
        for a in [public, local] {
            hb.shared.proto.lock().unwrap().book.add(a);
            for _ in 0..crate::addrbook::MAX_FAILURES {
                let (x, y) = (io::ErrorKind::TimedOut, io::ErrorKind::HostUnreachable);
                hb.shared
                    .on_connect_error(a, &if a == public { x } else { y }.into());
            }
        }
        // Le pair local répond : Internet peut être coupé, mais pas la boucle locale.
        assert_eq!(
            hb.shared.proto.lock().unwrap().book.candidates(10),
            vec![public]
        );
        hb.stop();
    }

    #[test]
    fn full_node_makes_room_for_another_network() {
        let b = test_node("evictin", 0);
        let mut c = cfg(&b, true, vec![]);
        c.max_inbound = 4;
        let hb = start(c, Arc::clone(&b.node)).unwrap();
        let _s: Vec<TcpStream> = (0..4)
            .map(|i| raw_peer(hb.local_addr().unwrap(), 100 + i))
            .collect();
        wait_until("connexions", Duration::from_secs(5), || {
            hb.shared.proto.lock().unwrap().ready_count() == 4
        });
        // Quatre machines du même hébergeur, dont une du réseau local.
        pretend(&hb, |i| {
            if i == 0 {
                "192.168.1.73".parse().unwrap()
            } else {
                std::net::Ipv4Addr::new(203, 0, 113, i as u8).into()
            }
        });
        let idle = {
            let conns = hb.shared.conns.lock().unwrap();
            let public = |c: &Conn| c.addr.ip().to_string().starts_with("203.");
            *conns
                .iter()
                .filter(|(_, c)| public(c))
                .map(|(id, _)| id)
                .min()
                .unwrap()
        };
        hb.shared.proto.lock().unwrap().set_greeted(idle, false);
        let same: SocketAddr = "203.0.113.200:9".parse().unwrap();
        let other: SocketAddr = "198.51.100.1:9".parse().unwrap();
        assert!(hb.shared.admit(&same).is_err());
        assert!(hb.shared.admit(&other).is_ok());
        assert_eq!(hb.peer_count(), 3, "une place libérée");
        // La plus ancienne n'avait pas fini de se présenter : c'est elle qui part.
        assert!(!hb.shared.conns.lock().unwrap().contains_key(&idle));
        let lan = |c: &Conn| c.addr.ip().to_string() == "192.168.1.73";
        assert!(hb.shared.conns.lock().unwrap().values().any(lan));
        hb.stop();
    }

    #[test]
    fn big_message_before_the_handshake_is_refused_at_once() {
        let b = test_node("bigfirst", 0);
        let hb = start(cfg(&b, true, vec![]), Arc::clone(&b.node)).unwrap();
        let mut s = TcpStream::connect(hb.local_addr().unwrap()).unwrap();
        // En-tête seul d'un message `tx` de 3 Mo : refusé avant de recevoir la suite.
        let mut head = crate::params::chain().magic.to_vec();
        head.extend_from_slice(b"tx\0\0\0\0\0\0\0\0\0\0");
        head.extend_from_slice(&3_000_000u32.to_le_bytes());
        head.extend_from_slice(&[0; 4]);
        std::io::Write::write_all(&mut s, &head).unwrap();
        assert!(closed_within(&mut s, Duration::from_secs(2)));
        hb.stop();
    }

    #[test]
    fn silent_connections_leave_before_real_peers() {
        let b = test_node("evictmute", 0);
        let mut c = cfg(&b, true, vec![]);
        c.max_inbound = 4;
        let hb = start(c, Arc::clone(&b.node)).unwrap();
        let _s: Vec<TcpStream> = (0..4)
            .map(|i| raw_peer(hb.local_addr().unwrap(), 200 + i))
            .collect();
        wait_until("connexions", Duration::from_secs(5), || {
            hb.peer_count() == 4
        });
        // Trois vrais pairs du même réseau, une connexion muette d'un autre.
        pretend(&hb, |i| {
            if i == 0 {
                std::net::Ipv4Addr::new(192, 0, 2, 1).into()
            } else {
                std::net::Ipv4Addr::new(203, 0, 113, i as u8).into()
            }
        });
        let mute = {
            let conns = hb.shared.conns.lock().unwrap();
            let is_mute = |c: &Conn| c.addr.ip().to_string() == "192.0.2.1";
            *conns.iter().find(|(_, c)| is_mute(c)).unwrap().0
        };
        {
            let mut proto = hb.shared.proto.lock().unwrap();
            proto.set_greeted(mute, false);
            proto.age(mute, Duration::from_secs(3));
        }
        let other: SocketAddr = "198.51.100.1:9".parse().unwrap();
        assert!(hb.shared.admit(&other).is_ok());
        assert_eq!(hb.peer_count(), 3);
        assert!(!hb.shared.conns.lock().unwrap().contains_key(&mute));
        hb.stop();
    }

    fn relay_node(name: &str) -> (TestNode, NetHandle) {
        let t = test_node(name, 0);
        let mut c = cfg(&t, true, vec![]);
        c.relay = Some("127.0.0.1:0".parse().unwrap());
        c.only_peers = true;
        let h = start(c, Arc::clone(&t.node)).unwrap();
        (t, h)
    }

    #[test]
    fn relay_visitors_are_strangers_and_one_fault_spares_the_others() {
        let (_t, h) = relay_node("relay");
        let relay = h.relay_addr().unwrap();
        // Plus de quatre visiteurs, tous vus depuis 127.0.0.1.
        let mut s: Vec<TcpStream> = (0..6).map(|i| raw_peer(relay, 300 + i)).collect();
        wait_until("visiteurs", Duration::from_secs(10), || h.peer_count() == 6);
        let ips: HashSet<_> = h.peers().iter().map(|(a, _)| a.ip()).collect();
        assert_eq!(ips.len(), 6);
        assert!(ips.iter().all(|ip| is_relayed(ip) && !is_local(ip)));
        // Un message invalide coupe son auteur seulement, et rien n'est retenu contre les autres.
        std::io::Write::write_all(&mut s[0], &[7; 64]).unwrap();
        assert!(closed_within(&mut s[0], Duration::from_secs(3)));
        wait_until("un de moins", Duration::from_secs(3), || {
            h.peer_count() == 5
        });
        assert!(*h.shared.relay_after.lock().unwrap() > Instant::now());
        let _again = raw_peer(relay, 400);
        wait_until("retour", Duration::from_secs(5), || h.peer_count() == 6);
        let direct = raw_peer(h.local_addr().unwrap(), 401);
        wait_until("direct", Duration::from_secs(5), || h.peer_count() == 7);
        drop(direct);
        // Rien d'eux n'entre dans le carnet.
        assert!(h.shared.proto.lock().unwrap().book.is_empty());
        h.stop();
    }

    #[test]
    fn relay_visitors_leave_room_for_the_others() {
        let t = test_node("relayroom", 0);
        let mut c = cfg(&t, true, vec![]);
        c.relay = Some("127.0.0.1:0".parse().unwrap());
        c.only_peers = true;
        c.max_inbound = RELAY_SPARE + 2;
        let h = start(c, Arc::clone(&t.node)).unwrap();
        let relay = h.relay_addr().unwrap();
        let _s: Vec<TcpStream> = (0..2).map(|i| raw_peer(relay, 500 + i)).collect();
        wait_until("visiteurs", Duration::from_secs(5), || h.peer_count() == 2);
        assert!(h.shared.admit(&relayed(999, 1)).is_err());
        assert!(h.shared.admit(&"198.51.100.1:9".parse().unwrap()).is_ok());
        // Un visiteur muet cède sa place.
        let id = *h.shared.conns.lock().unwrap().keys().min().unwrap();
        {
            let mut proto = h.shared.proto.lock().unwrap();
            proto.set_greeted(id, false);
            proto.age(id, Duration::from_secs(3));
        }
        assert!(h.shared.admit(&relayed(999, 1)).is_ok());
        assert_eq!(h.peer_count(), 1);
        // De nouveau plein : celui qui occupe une place sans rien apporter la rend aussi.
        let _more = raw_peer(relay, 502);
        wait_until("visiteur", Duration::from_secs(5), || h.peer_count() == 2);
        let ready = || h.shared.proto.lock().unwrap().ready_count() == 2;
        wait_until("présentés", Duration::from_secs(5), ready);
        assert!(h.shared.admit(&relayed(999, 1)).is_err());
        let id = *h.shared.conns.lock().unwrap().keys().min().unwrap();
        h.shared.proto.lock().unwrap().age(id, RELAY_GRACE);
        assert!(h.shared.admit(&relayed(999, 1)).is_ok());
        assert!(!h.shared.conns.lock().unwrap().contains_key(&id));
        h.stop();
    }

    #[test]
    fn relay_listens_on_this_machine_only() {
        let t = test_node("relaylan", 0);
        let mut c = cfg(&t, false, vec![]);
        c.only_peers = true;
        c.relay = Some("0.0.0.0:0".parse().unwrap());
        assert!(start(c, Arc::clone(&t.node)).is_err());
        // Ni sans `only_peers`.
        let mut c = cfg(&t, false, vec![]);
        c.relay = Some("127.0.0.1:0".parse().unwrap());
        assert!(start(c, Arc::clone(&t.node)).is_err());
    }

    #[test]
    fn only_peers_never_calls_a_learned_address() {
        let b = test_node("only-b", 0);
        let hb = start(cfg(&b, true, vec![]), Arc::clone(&b.node)).unwrap();
        for only in [true, false] {
            let a = test_node(&format!("only-a{only}"), 0);
            let mut c = cfg(&a, false, vec![]);
            c.only_peers = only;
            let ha = start(c, Arc::clone(&a.node)).unwrap();
            let learned = hb.local_addr().unwrap();
            ha.shared.proto.lock().unwrap().book.add(learned);
            let end = Instant::now() + Duration::from_secs(4);
            while ha.peer_count() == 0 && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(50));
            }
            assert_eq!(ha.peer_count(), usize::from(!only));
            ha.stop();
        }
        hb.stop();
    }
}
