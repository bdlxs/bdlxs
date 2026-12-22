//! Réseau entre nœuds : threads seulement (écoute, connexions sortantes, lecture et écriture
//! par pair, tenue). Toute la logique est dans `peerlogic` ; ici, aucune lecture ou écriture
//! réseau ne se fait verrou du nœud tenu.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufReader, BufWriter, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::addrbook::{AddrBook, BanList};
use crate::mining::LocalNode;
use crate::p2p::{read_net, write_net, NetMsg};
use crate::peerlogic::{Action, PeerId, Protocol, Timeouts};

/// Connexions entrantes au plus depuis une même adresse IP.
pub const MAX_PER_IP: usize = 4;
/// Messages en attente d'envoi au plus par pair ; au-delà, le pair est coupé.
pub const MAX_QUEUE: usize = 256;
const TICK: Duration = Duration::from_secs(1);
/// Les blocs minés ici sont annoncés au plus tard après ce délai.
const LOCAL_BLOCK_POLL: Duration = Duration::from_millis(200);
const SAVE_EVERY: Duration = Duration::from_secs(5 * 60);
/// Une adresse sortante n'est réessayée qu'après ce délai.
const RETRY_AFTER: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Une écriture bloquée plus longtemps (pair qui ne lit plus) coupe la connexion.
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);

pub struct NetConfig {
    pub listen: Option<SocketAddr>,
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
    tx: SyncSender<NetMsg>,
    /// Pour couper la connexion depuis un autre thread.
    stream: TcpStream,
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
    listen: Option<SocketAddr>,
    max_inbound: usize,
    max_outbound: usize,
}

pub struct NetHandle {
    shared: Arc<Shared>,
    local: Option<SocketAddr>,
}

fn canon(ip: IpAddr) -> IpAddr {
    ip.to_canonical()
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
    let book = AddrBook::load(&cfg.data_dir.join("peers.dat"));
    let mut proto = Protocol::new(book, local);
    proto.timeouts = cfg.timeouts;
    let conns: Conns = Arc::new(Mutex::new(HashMap::new()));
    node.lock().unwrap().peer_view = Some(PeerView(Arc::clone(&conns)));
    let shared = Arc::new(Shared {
        node,
        proto: Mutex::new(proto),
        conns,
        bans: Mutex::new(BanList::load(&cfg.data_dir.join("banned.dat"))),
        connecting: Mutex::new(HashSet::new()),
        next_id: AtomicU64::new(1),
        stop: AtomicBool::new(false),
        peers: cfg.peers,
        listen: local,
        max_inbound: cfg.max_inbound,
        max_outbound: cfg.max_outbound,
    });
    if let Some(l) = listener {
        l.set_nonblocking(true)?;
        let sh = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("p2p-ecoute".into())
            .spawn(move || sh.accept_loop(l))?;
    }
    let sh = Arc::clone(&shared);
    std::thread::Builder::new()
        .name("p2p-tenue".into())
        .spawn(move || sh.maintenance_loop())?;
    Ok(NetHandle { shared, local })
}

impl NetHandle {
    /// Adresse d'écoute effective (port choisi par le système si 0 a été demandé).
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.local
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
        if let Err(e) = self.proto.lock().unwrap().book.save() {
            eprintln!("peers.dat : {e}");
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
        match c.tx.try_send(msg) {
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
        if let Some(addr) = addr {
            let mut bans = self.bans.lock().unwrap();
            bans.ban(addr.ip(), SystemTime::now());
            if let Err(e) = bans.save() {
                eprintln!("banned.dat : {e}");
            }
            eprintln!("pair {addr} banni : {reason}");
        }
        self.cut(id);
    }

    /// Refuse une connexion entrante : IP bannie, trop d'entrants, ou trop depuis cette IP.
    fn admit(&self, addr: &SocketAddr) -> Result<(), &'static str> {
        if self
            .bans
            .lock()
            .unwrap()
            .is_banned(addr.ip(), SystemTime::now())
        {
            return Err("banni");
        }
        let conns = self.conns.lock().unwrap();
        let inbound: Vec<&Conn> = conns.values().filter(|c| c.inbound).collect();
        if inbound.len() >= self.max_inbound {
            return Err("trop de pairs entrants");
        }
        let ip = canon(addr.ip());
        if inbound.iter().filter(|c| canon(c.addr.ip()) == ip).count() >= MAX_PER_IP {
            return Err("trop de connexions depuis cette adresse");
        }
        Ok(())
    }

    fn accept_loop(self: Arc<Self>, listener: TcpListener) {
        while !self.stopping() {
            match listener.accept() {
                Ok((s, addr)) => {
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
        self.conns.lock().unwrap().insert(
            id,
            Conn {
                addr,
                inbound,
                tx,
                stream,
            },
        );
        std::thread::Builder::new()
            .name(format!("p2p-ecr-{id}"))
            .spawn(move || write_loop(rx, writer))?;
        {
            let mut proto = self.proto.lock().unwrap();
            let acts = proto.on_connected(&self.node, id, addr, inbound, Instant::now());
            self.execute(&proto, acts);
        }
        let sh = Arc::clone(&self);
        std::thread::Builder::new()
            .name(format!("p2p-lec-{id}"))
            .spawn(move || sh.read_loop(id, reader))?;
        Ok(())
    }

    fn read_loop(self: Arc<Self>, id: PeerId, stream: TcpStream) {
        let mut r = BufReader::new(stream);
        loop {
            match read_net(&mut r) {
                Ok(Ok(msg)) => {
                    let mut proto = self.proto.lock().unwrap();
                    let acts = proto.on_message(&self.node, id, msg, Instant::now());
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
        let c = self.conns.lock().unwrap().remove(&id);
        if let Some(c) = c {
            let _ = c.stream.shutdown(Shutdown::Both);
        }
        self.proto.lock().unwrap().on_disconnected(id);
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
            if last_save.elapsed() >= SAVE_EVERY {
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
        let mut cands = self.peers.clone();
        cands.extend(
            self.proto
                .lock()
                .unwrap()
                .book
                .candidates(4 * self.max_outbound + 16),
        );
        let now = SystemTime::now();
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
                        Err(e) => {
                            eprintln!("sortant {a} : {e}");
                            sh.proto.lock().unwrap().book.mark_failed(a);
                        }
                    }
                    sh.connecting.lock().unwrap().remove(&a);
                });
            if spawned.is_err() {
                self.connecting.lock().unwrap().remove(&a);
            }
        }
    }
}

fn write_loop(rx: Receiver<NetMsg>, stream: TcpStream) {
    let mut w = BufWriter::new(&stream);
    while let Ok(msg) = rx.recv() {
        if write_net(&mut w, &msg).is_err() || w.flush().is_err() {
            break;
        }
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
            listen: listen.then(|| "127.0.0.1:0".parse().unwrap()),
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
        ha.stop();
        hb.stop();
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
        let t = test_node("nopeer", 5);
        // Port 1 sur la boucle locale : connexion refusée.
        let h = start(
            cfg(&t, false, vec!["127.0.0.1:1".parse().unwrap()]),
            Arc::clone(&t.node),
        )
        .unwrap();
        let mut src = LocalTemplateSource::new(Arc::clone(&t.node));
        assert_eq!(src.get_block_template().unwrap().height, 6);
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
}
