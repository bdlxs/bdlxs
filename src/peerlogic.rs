//! Protocole entre nœuds, sans socket : messages reçus → actions à exécuter (envois,
//! déconnexions, bannissements). Le verrou du nœud n'est jamais tenu pendant un envoi : les
//! actions sont exécutées par l'appelant (`net`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::addrbook::{host, is_relayed, same_network, shuffle, AddrBook, RELAY_HOST};
use crate::block::Block;
use crate::chainstate::{self, BlockOutcome, BlockReject, MAX_MISSING};
use crate::header::Hash256;
use crate::headertree::{HeaderProbe, HeaderReject};
use crate::mining::{LocalNode, UtxoReadView};
use crate::p2p::{
    Inv, InvKind, NetMsg, VersionMsg, MAX_ADDR, MAX_HEADERS, PROTOCOL_VERSION, SERVICES, USER_AGENT,
};
use crate::pow::HeaderHistory;

pub type PeerId = u64;

pub const BLOCKS_IN_FLIGHT_PER_PEER: usize = 16;
pub const BLOCK_STALL: Duration = Duration::from_secs(60);
/// Transactions demandées au plus pour un même `inv`.
pub const MAX_TX_REQUEST: usize = 128;
/// Transactions du mempool annoncées au plus à la fois.
const MAX_ANNOUNCED: usize = 1_000;
/// Au-delà de ce nombre de `block_stall`, un bloc promis est demandé à un autre pair, même si
/// celui-ci en envoie d'autres au compte-gouttes.
const MAX_STALLS: u32 = 5;
/// Blocs demandés par un même pair en attente d'envoi au plus (le reste est ignoré).
pub const MAX_BLOCKS_SERVED: usize = 128;
/// Entrées d'un `getdata` prises en compte au plus : aucun nœud n'en demande davantage.
pub const MAX_GETDATA: usize = MAX_BLOCKS_SERVED + MAX_TX_REQUEST;
/// Octets en attente d'envoi à un pair au-delà desquels plus aucun bloc n'est lu pour lui : la
/// suite part quand il a lu (`serve_pending`).
pub const SERVE_AHEAD: usize = 4 * 1024 * 1024;
/// Transactions refusées par nos seules règles de relais, tolérées d'affilée par adresse ; une de
/// plus par minute.
const MAX_ODD_TXS: u32 = 20;
/// Adresses suivies au plus pour ce compte.
const MAX_ODD_HOSTS: usize = 4_096;
/// Adresses acceptées au plus d'un même pair pendant sa connexion.
pub const MAX_ADDR_PER_PEER: usize = 1_000;
/// En-têtes annoncés au plus dans une annonce de nouveau bloc.
const MAX_ANNOUNCE: usize = 8;
/// Réponses `headers` qui ne se raccrochent pas à notre arbre tolérées avant déconnexion.
const MAX_UNCONNECTING: u32 = 10;
/// Délai avant de redemander des en-têtes datés trop loin dans le futur.
const TOO_NEW_RETRY: Duration = Duration::from_secs(10);
/// Avertissements sur l'horloge : pas plus d'un par période.
const CLOCK_WARN_EVERY: Duration = Duration::from_secs(600);
/// Version minimale de protocole acceptée.
const MIN_PROTOCOL: i32 = 70015;
/// Au-delà de cet âge de la pointe, le nœud se considère en synchronisation : il n'annonce
/// pas les blocs reçus et ne demande pas de transactions. Au moins 20 blocs de retard : au
/// rythme lent, 24 h sans bloc sont normales.
const RECENT_TIP: u32 = 24 * 3600;

/// Délais du protocole (abaissés dans les tests).
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub handshake: Duration,
    pub ping_every: Duration,
    pub silent: Duration,
    pub block_stall: Duration,
    /// Intervalle entre deux annonces des transactions locales non confirmées.
    pub reannounce: Duration,
    /// Attente au plus d'une première réponse d'un pair donné par `--peer` avant de miner
    /// (sans limite pour un nœud encore au genesis).
    pub peer_wait: Duration,
    /// Même attente quand seul le carnet d'adresses connaît des pairs.
    pub book_wait: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Timeouts {
            handshake: Duration::from_secs(10),
            ping_every: Duration::from_secs(120),
            silent: Duration::from_secs(20 * 60),
            block_stall: BLOCK_STALL,
            reannounce: Duration::from_secs(10 * 60),
            peer_wait: Duration::from_secs(10 * 60),
            book_wait: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Send(PeerId, NetMsg),
    Broadcast { msg: NetMsg, except: Option<PeerId> },
    Disconnect(PeerId),
    Ban(PeerId, &'static str),
    TipChanged,
}

pub struct PeerInfo {
    pub addr: SocketAddr,
    pub inbound: bool,
    pub handshake_done: bool,
    pub wants_headers: bool,
    /// Meilleur en-tête que le pair nous a montré.
    pub best_known: Option<Hash256>,
    /// Dernier bloc connu qu'il a annoncé : sa chaîne, même si elle a moins de travail (choix
    /// manuel).
    last_known: Option<Hash256>,
    /// Blocs demandés à ce pair, avec l'heure de la demande.
    pub in_flight: HashMap<Hash256, Instant>,
    got_version: bool,
    got_verack: bool,
    /// Déconnexion demandée : plus aucune demande ne lui est faite.
    closing: bool,
    connected_at: Instant,
    last_recv: Instant,
    last_ping: Instant,
    ping_nonce: Option<u64>,
    addr_served: bool,
    addr_received: usize,
    unconnecting: u32,
    /// Dernier en-tête reçu daté trop loin dans le futur : les en-têtes seront redemandés.
    too_new: Option<Instant>,
    /// Dernier bloc demandé reçu de lui : un pair lent mais qui avance n'est pas coupé.
    last_block: Instant,
    /// Blocs qu'il a demandés, pas encore envoyés.
    serving: VecDeque<Hash256>,
    /// Octets en attente d'envoi vers lui (tenu par `net`).
    queued: Arc<AtomicUsize>,
    /// Il nous a déjà appris un bloc ou une transaction valable.
    useful: bool,
    /// Branche trop longue pour l'arbre, en cours de vérification.
    probe: Option<HeaderProbe>,
}

impl PeerInfo {
    /// Ce qu'il a annoncé montre qu'il a ce bloc.
    fn has(&self, tree: &crate::headertree::HeaderTree, hash: &Hash256) -> bool {
        let known = [self.best_known, self.last_known];
        tree.height_of(hash).is_some_and(|h| {
            known
                .iter()
                .flatten()
                .any(|tip| tree.ancestor(tip, h) == Some(*hash))
        })
    }
}

pub struct Protocol {
    /// Par adresse, transactions refusées par nos seules règles de relais, et depuis quand ce
    /// nombre est à jour (une de moins par minute). Survit à une reconnexion.
    odd_txs: HashMap<IpAddr, (u32, Instant)>,
    peers: HashMap<PeerId, PeerInfo>,
    /// Pairs donnés par `--peer`.
    pub trusted: Vec<IpAddr>,
    pub book: AddrBook,
    listen: Option<SocketAddr>,
    nonce: u64,
    /// Donné aux visiteurs d'un relais à la place de `nonce`, qui permettrait de reconnaître ce nœud
    /// en l'appelant par son adresse.
    relay_nonce: u64,
    pub timeouts: Timeouts,
    last_reannounce: Instant,
    /// Dernier avertissement sur l'horloge.
    clock_warned: Option<Instant>,
}

fn random_nonce() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    h.finish()
}

/// Pointe active récente (sauf en regtest, aux dates figées) : synchronisé (annonces et
/// transactions). Des en-têtes meilleurs dont les blocs manquent n'y changent rien : sinon un
/// pair qui les retient empêcherait d'annoncer les blocs minés ici.
fn synced(n: &LocalNode) -> bool {
    crate::params::chain().network == crate::params::Network::Regtest
        || n.tree.get(&n.tree.active_tip()).is_some_and(|h| {
            let height = n.tree.height_of(&n.tree.active_tip()).unwrap_or(0);
            let old = RECENT_TIP.max(20 * crate::params::pace(height + 1).spacing);
            h.time.saturating_add(old) >= crate::consensus::now()
        })
}

/// Transactions à annoncer : le mempool, ou un échantillon au hasard s'il est trop grand. Celles
/// du portefeuille local y sont, remises si besoin, sans y être plus souvent que les autres :
/// rien ne montre qu'elles partent d'ici.
fn known_txids(n: &mut LocalNode) -> Vec<Hash256> {
    n.local_txids();
    let mut out = n.mempool.txids();
    shuffle(&mut out);
    out.truncate(MAX_ANNOUNCED);
    out
}

fn tx_inv(txids: &[Hash256]) -> NetMsg {
    NetMsg::Inv(
        txids
            .iter()
            .map(|h| Inv {
                kind: InvKind::Tx,
                hash: *h,
            })
            .collect(),
    )
}

impl Protocol {
    pub fn new(book: AddrBook, listen: Option<SocketAddr>) -> Protocol {
        Protocol {
            odd_txs: HashMap::new(),
            peers: HashMap::new(),
            trusted: Vec::new(),
            book,
            listen,
            nonce: random_nonce(),
            relay_nonce: random_nonce(),
            timeouts: Timeouts::default(),
            last_reannounce: Instant::now(),
            clock_warned: None,
        }
    }

    /// Le plus ancien pair de `ids` qui, après deux secondes, ne s'est toujours pas présenté.
    pub fn silent(&self, ids: &[PeerId], now: Instant) -> Option<PeerId> {
        let late = |p: &PeerInfo| {
            !p.handshake_done
                && now.saturating_duration_since(p.connected_at) > Duration::from_secs(2)
        };
        ids.iter()
            .copied()
            .filter(|id| self.peers.get(id).is_some_and(late))
            .min()
    }

    /// Le plus ancien pair de `ids` qui n'a rien apporté en `grace` ou plus.
    pub fn idle(&self, ids: &[PeerId], now: Instant, grace: Duration) -> Option<PeerId> {
        let idle =
            |p: &PeerInfo| !p.useful && now.saturating_duration_since(p.connected_at) > grace;
        ids.iter()
            .copied()
            .filter(|id| self.peers.get(id).is_some_and(idle))
            .min()
    }

    /// Pair à écarter parmi `ids` s'il faut une place : d'abord ceux qui n'ont pas fini de se
    /// présenter, puis ceux qui n'ont rien apporté, les plus récents en premier.
    pub fn least_useful(&self, ids: &[PeerId]) -> Option<PeerId> {
        ids.iter().copied().min_by_key(|id| {
            let p = self.peers.get(id);
            (
                p.is_some_and(|p| p.handshake_done),
                p.is_some_and(|p| p.useful),
                std::cmp::Reverse(*id),
            )
        })
    }

    #[cfg(test)]
    pub(crate) fn age(&mut self, id: PeerId, by: Duration) {
        self.peers.get_mut(&id).unwrap().connected_at -= by;
    }

    #[cfg(test)]
    pub(crate) fn set_greeted(&mut self, id: PeerId, done: bool) {
        self.peers.get_mut(&id).unwrap().handshake_done = done;
    }

    #[cfg(test)]
    pub(crate) fn ready_count(&self) -> usize {
        self.peers.values().filter(|p| p.handshake_done).count()
    }

    /// Compteur des octets en attente d'envoi vers `id`, à tenir à jour par l'appelant.
    pub fn set_queue_meter(&mut self, id: PeerId, queued: Arc<AtomicUsize>) {
        if let Some(p) = self.peers.get_mut(&id) {
            p.queued = queued;
        }
    }

    /// Meilleur en-tête que ce pair nous a montré.
    pub fn best_known(&self, id: PeerId) -> Option<Hash256> {
        self.peers.get(&id)?.best_known
    }

    /// Nonce de nos messages `version` (détection de connexion à soi-même).
    pub fn nonce(&self) -> u64 {
        self.nonce
    }

    pub fn peer(&self, id: PeerId) -> Option<&PeerInfo> {
        self.peers.get(&id)
    }

    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }

    /// `hidden` : tait l'adresse d'écoute (visiteur venu par un relais).
    fn our_version(&self, n: &LocalNode, hidden: bool) -> NetMsg {
        NetMsg::Version(VersionMsg {
            version: PROTOCOL_VERSION,
            services: SERVICES,
            timestamp: crate::consensus::now() as i64,
            addr_from: self.listen.filter(|_| !hidden),
            nonce: if hidden { self.relay_nonce } else { self.nonce },
            user_agent: USER_AGENT.to_string(),
            start_height: n.utxo.height() as i32,
            relay: true,
        })
    }

    pub fn on_connected(
        &mut self,
        node: &Mutex<LocalNode>,
        id: PeerId,
        addr: SocketAddr,
        inbound: bool,
        now: Instant,
    ) -> Vec<Action> {
        self.peers.insert(
            id,
            PeerInfo {
                addr,
                inbound,
                handshake_done: false,
                wants_headers: false,
                best_known: None,
                last_known: None,
                in_flight: HashMap::new(),
                got_version: false,
                got_verack: false,
                closing: false,
                connected_at: now,
                last_recv: now,
                last_ping: now,
                ping_nonce: None,
                addr_served: false,
                addr_received: 0,
                unconnecting: 0,
                too_new: None,
                last_block: now,
                serving: VecDeque::new(),
                queued: Arc::new(AtomicUsize::new(0)),
                useful: false,
                probe: None,
            },
        );
        if inbound {
            return vec![];
        }
        let v = self.our_version(&node.lock().unwrap(), false);
        vec![Action::Send(id, v)]
    }

    pub fn on_disconnected(&mut self, node: &Mutex<LocalNode>, id: PeerId) {
        node.lock().unwrap().tree.release(id);
        if let Some(p) = self.peers.remove(&id) {
            if !p.inbound && !p.handshake_done {
                // Il accepte la connexion mais ce n'est pas un nœud (ou il n'a pas de place).
                self.book.mark_failed(p.addr);
            }
        }
    }

    fn disconnect(&mut self, id: PeerId) -> Vec<Action> {
        if let Some(p) = self.peers.get_mut(&id) {
            p.closing = true;
            p.in_flight.clear();
        }
        vec![Action::Disconnect(id)]
    }

    fn ban(&mut self, id: PeerId, reason: &'static str) -> Vec<Action> {
        if let Some(p) = self.peers.get_mut(&id) {
            p.closing = true;
            p.in_flight.clear();
        }
        vec![Action::Ban(id, reason)]
    }

    pub fn on_message(
        &mut self,
        node: &Mutex<LocalNode>,
        id: PeerId,
        msg: NetMsg,
        now: Instant,
    ) -> Vec<Action> {
        let Some(p) = self.peers.get_mut(&id) else {
            return vec![];
        };
        if p.closing {
            return vec![];
        }
        p.last_recv = now;
        if !p.handshake_done {
            return match msg {
                NetMsg::Version(v) => self.on_version(node, id, v),
                NetMsg::Verack => {
                    p.got_verack = true;
                    self.maybe_complete(node, id)
                }
                _ => self.disconnect(id),
            };
        }
        match msg {
            NetMsg::Version(_) => self.disconnect(id),
            NetMsg::Verack | NetMsg::Unknown(_) => vec![],
            NetMsg::Ping(n) => vec![Action::Send(id, NetMsg::Pong(n))],
            NetMsg::Pong(n) => {
                if p.ping_nonce == Some(n) {
                    p.ping_nonce = None;
                }
                vec![]
            }
            NetMsg::SendHeaders => {
                p.wants_headers = true;
                vec![]
            }
            NetMsg::GetAddr => {
                if p.addr_served {
                    return vec![];
                }
                p.addr_served = true;
                let peer_addr = p.addr;
                vec![Action::Send(
                    id,
                    NetMsg::Addr(self.book.sample(MAX_ADDR, &peer_addr)),
                )]
            }
            NetMsg::Addr(list) => {
                let from = p.addr;
                for a in list {
                    if p.addr_received >= MAX_ADDR_PER_PEER {
                        break;
                    }
                    p.addr_received += 1;
                    self.book.add_from(a, &from);
                }
                vec![]
            }
            NetMsg::NotFound(invs) => {
                let mut asked = false;
                for i in invs {
                    if p.in_flight.remove(&i.hash).is_some() {
                        asked = true;
                        // Il n'a pas ce qu'il annonçait : plus rien à lui demander avant sa
                        // prochaine annonce (sinon la même demande repartirait en boucle).
                        p.best_known = None;
                        p.last_known = None;
                    }
                }
                if !asked {
                    return vec![];
                }
                let n = node.lock().unwrap();
                self.request_blocks(&n, now)
            }
            NetMsg::GetHeaders { locator, stop } => {
                let n = node.lock().unwrap();
                let hs = n.tree.headers_after(&locator, &stop, MAX_HEADERS);
                vec![Action::Send(id, NetMsg::Headers(hs))]
            }
            NetMsg::GetData(invs) => self.on_getdata(node, id, invs),
            NetMsg::Headers(hs) => self.on_headers(node, id, hs, now),
            NetMsg::Block(b) => self.on_block(node, id, b, now),
            NetMsg::Inv(invs) => self.on_inv(node, id, invs),
            NetMsg::Tx(tx) => self.on_tx(node, id, tx, now),
        }
    }

    fn on_version(&mut self, node: &Mutex<LocalNode>, id: PeerId, v: VersionMsg) -> Vec<Action> {
        let own_nonce = self.nonce;
        let p = self.peers.get_mut(&id).unwrap();
        let hidden = is_relayed(&p.addr.ip());
        // Ce nœud s'est appelé lui-même. Rien de tel à travers un relais : réagir à `nonce` d'un côté, ou
        // à `relay_nonce` de l'autre, dirait à qui les répète quel nœud se cache derrière.
        let myself = v.nonce == own_nonce && !hidden;
        if p.got_version || myself || v.version < MIN_PROTOCOL {
            return self.disconnect(id);
        }
        p.got_version = true;
        let inbound = p.inbound;
        if inbound {
            // Un pair entrant qui écoute : son adresse vue d'ici, avec le port qu'il annonce.
            if let Some(listen) = v.addr_from {
                let a = SocketAddr::new(p.addr.ip(), listen.port());
                self.book.add(a);
            }
        }
        let mut acts = Vec::new();
        if inbound {
            let ours = self.our_version(&node.lock().unwrap(), hidden);
            acts.push(Action::Send(id, ours));
        }
        acts.push(Action::Send(id, NetMsg::Verack));
        acts.extend(self.maybe_complete(node, id));
        acts
    }

    fn maybe_complete(&mut self, node: &Mutex<LocalNode>, id: PeerId) -> Vec<Action> {
        let p = self.peers.get_mut(&id).unwrap();
        if !(p.got_version && p.got_verack) || p.handshake_done {
            return vec![];
        }
        p.handshake_done = true;
        if !p.inbound {
            let a = p.addr;
            self.book.mark_good(a);
        }
        let mut n = node.lock().unwrap();
        let locator = n.tree.locator(&n.tree.best_tip());
        let mut acts = vec![
            Action::Send(id, NetMsg::SendHeaders),
            Action::Send(id, NetMsg::GetAddr),
            Action::Send(
                id,
                NetMsg::GetHeaders {
                    locator,
                    stop: [0; 32],
                },
            ),
        ];
        let known = known_txids(&mut n);
        if !known.is_empty() {
            acts.push(Action::Send(id, tx_inv(&known)));
        }
        acts
    }

    /// Suit des en-têtes que l'arbre n'a pas la place de garder. Dès que leur travail dépasse
    /// notre meilleure chaîne, la place leur est accordée et ils sont redemandés.
    fn follow_probe(
        &mut self,
        n: &mut LocalNode,
        id: PeerId,
        mut probe: HeaderProbe,
        hs: &[crate::header::BlockHeader],
        full: bool,
    ) -> Vec<Action> {
        let now_s = crate::consensus::now();
        for h in hs {
            if n.tree.is_invalid(&h.hash()) {
                return self.ban(id, "parent-invalide");
            }
            match probe.push(h, now_s) {
                Ok(()) => {}
                Err(HeaderReject::Invalid(r)) => return self.ban(id, r),
                Err(HeaderReject::TimeTooNew) => {
                    self.note_too_new(id, h.time, Instant::now());
                    return vec![];
                }
                Err(_) => return vec![],
            }
        }
        let locator = if n.tree.get(&probe.start).is_none() {
            // Point de départ évincé entre-temps : tout reprendre.
            n.tree.locator(&n.tree.best_tip())
        } else if n.tree.grant(id, &probe) {
            n.tree.locator(&probe.start)
        } else if full {
            let locator = vec![probe.tip, probe.start];
            self.peers.get_mut(&id).unwrap().probe = Some(probe);
            locator
        } else {
            return vec![]; // branche finie, moins de travail que la nôtre
        };
        vec![Action::Send(
            id,
            NetMsg::GetHeaders {
                locator,
                stop: [0; 32],
            },
        )]
    }

    fn on_headers(
        &mut self,
        node: &Mutex<LocalNode>,
        id: PeerId,
        hs: Vec<crate::header::BlockHeader>,
        now: Instant,
    ) -> Vec<Action> {
        let mut n = node.lock().unwrap();
        // Un pair que nous avons appelé a répondu : s'il connaît mieux, la garde du template
        // prend le relais. Un inconnu qui se connecte ici ne met pas fin à l'attente.
        if self.peers.get(&id).is_some_and(|p| !p.inbound) {
            n.peer_wait = None;
        }
        if hs.is_empty() {
            return vec![];
        }
        let full = hs.len() == MAX_HEADERS;
        let p = self.peers.get_mut(&id).unwrap();
        if p.probe.as_ref().is_some_and(|x| x.tip == hs[0].prev_block) {
            let probe = p.probe.take().unwrap();
            return self.follow_probe(&mut n, id, probe, &hs, full);
        }
        let now_s = crate::consensus::now();
        let mut last = None;
        let mut too_long = None;
        for (i, h) in hs.iter().enumerate() {
            match n.tree.accept_header_from(id, *h, now_s) {
                Ok(_) => last = Some(h.hash()),
                Err(HeaderReject::UnknownParent) => {
                    let p = self.peers.get_mut(&id).unwrap();
                    p.unconnecting += 1;
                    if p.unconnecting > MAX_UNCONNECTING {
                        return self.disconnect(id);
                    }
                    let locator = n.tree.locator(&n.tree.best_tip());
                    return vec![Action::Send(
                        id,
                        NetMsg::GetHeaders {
                            locator,
                            stop: [0; 32],
                        },
                    )];
                }
                Err(HeaderReject::Invalid(r)) => return self.ban(id, r),
                Err(HeaderReject::ParentInvalid) => return self.ban(id, "parent-invalide"),
                Err(HeaderReject::TooManySideHeaders) => {
                    too_long = n.tree.probe(&h.prev_block).map(|x| (x, i));
                    break;
                }
                Err(HeaderReject::TimeTooNew) => {
                    self.note_too_new(id, h.time, now);
                    break;
                }
                Err(HeaderReject::Unverified) => {
                    eprintln!(
                        "bloc RandomX impossible à vérifier : il faut 256 Mio de mémoire libre"
                    );
                    break;
                }
            }
        }
        let mut acts = Vec::new();
        if let Some(last) = last {
            let p = self.peers.get_mut(&id).unwrap();
            p.unconnecting = 0;
            p.last_known = Some(last);
            let better = match p.best_known {
                Some(b) => n.tree.beats(&last, &b),
                None => true,
            };
            if better {
                p.best_known = Some(last);
            }
            if full && too_long.is_none() {
                acts.push(Action::Send(
                    id,
                    NetMsg::GetHeaders {
                        locator: n.tree.locator(&last),
                        stop: [0; 32],
                    },
                ));
            }
        }
        if let Some((probe, i)) = too_long {
            acts.extend(self.follow_probe(&mut n, id, probe, &hs[i..], full));
        }
        acts.extend(self.request_blocks(&n, now));
        acts
    }

    /// Un en-tête du pair est daté trop loin dans le futur : il sera valable bientôt, ou l'horloge
    /// de ce nœud retarde.
    fn note_too_new(&mut self, id: PeerId, time: u32, now: Instant) {
        if let Some(p) = self.peers.get_mut(&id) {
            p.too_new = Some(now);
        }
        let warned = self.clock_warned;
        if warned.map_or(true, |t| {
            now.saturating_duration_since(t) > CLOCK_WARN_EVERY
        }) {
            self.clock_warned = Some(now);
            let ahead = time.saturating_sub(crate::consensus::now());
            eprintln!(
                "bloc du pair {id} daté {ahead} s en avance : mis en attente. Si cela se répète, \
                 vérifier l'heure de cette machine"
            );
        }
    }

    /// Demande les blocs manquants de la meilleure branche aux pairs qui les ont, au plus
    /// `BLOCKS_IN_FLIGHT_PER_PEER` en vol par pair.
    fn request_blocks(&mut self, n: &LocalNode, now: Instant) -> Vec<Action> {
        let up_to_date = n.tree.best_tip() == n.tree.active_tip();
        if up_to_date && n.tree.chosen().is_none() {
            return vec![];
        }
        let mut missing = chainstate::missing_chosen(n, MAX_MISSING);
        if !up_to_date {
            missing.extend(chainstate::missing_blocks(n, MAX_MISSING));
        }
        let mut already: HashSet<Hash256> = self
            .peers
            .values()
            .flat_map(|p| p.in_flight.keys().copied())
            .collect();
        let mut ids: Vec<PeerId> = self.peers.keys().copied().collect();
        ids.sort_unstable();
        let mut asks: HashMap<PeerId, Vec<Inv>> = HashMap::new();
        for hash in missing {
            if already.contains(&hash) {
                continue;
            }
            let chosen = ids
                .iter()
                .copied()
                .filter(|pid| {
                    let p = &self.peers[pid];
                    p.handshake_done
                        && !p.closing
                        && p.in_flight.len() < BLOCKS_IN_FLIGHT_PER_PEER
                        && p.has(&n.tree, &hash)
                })
                .min_by_key(|pid| self.peers[pid].in_flight.len());
            if let Some(pid) = chosen {
                already.insert(hash);
                self.peers
                    .get_mut(&pid)
                    .unwrap()
                    .in_flight
                    .insert(hash, now);
                asks.entry(pid).or_default().push(Inv {
                    kind: InvKind::Block,
                    hash,
                });
            }
        }
        // Pairs sans rien à fournir de la meilleure branche : leur propre branche, si elle
        // dépasse notre chaîne active (la meilleure peut n'être que des en-têtes retenus).
        for pid in &ids {
            let p = &self.peers[pid];
            if !p.handshake_done || p.closing || !p.in_flight.is_empty() {
                continue;
            }
            let Some(tip) = p.best_known else { continue };
            for hash in chainstate::missing_on_branch(n, &tip, BLOCKS_IN_FLIGHT_PER_PEER) {
                if self.peers.values().any(|p| p.in_flight.contains_key(&hash)) {
                    continue;
                }
                let p = self.peers.get_mut(pid).unwrap();
                p.in_flight.insert(hash, now);
                asks.entry(*pid).or_default().push(Inv {
                    kind: InvKind::Block,
                    hash,
                });
            }
        }
        let mut out: Vec<(PeerId, Vec<Inv>)> = asks.into_iter().collect();
        out.sort_unstable_by_key(|(pid, _)| *pid);
        out.into_iter()
            .map(|(pid, invs)| Action::Send(pid, NetMsg::GetData(invs)))
            .collect()
    }

    fn on_block(
        &mut self,
        node: &Mutex<LocalNode>,
        id: PeerId,
        b: Block,
        now: Instant,
    ) -> Vec<Action> {
        let hash = b.header.hash();
        let mut requested = false;
        for (pid, p) in self.peers.iter_mut() {
            if p.in_flight.contains_key(&hash) {
                requested = true;
                // Les autres pairs gardent leur demande : cette copie est peut-être mauvaise.
                if *pid == id {
                    p.in_flight.remove(&hash);
                    p.last_block = now;
                }
            }
        }
        let mut n = node.lock().unwrap();
        // Bloc jamais demandé, sur une branche plus faible que la nôtre : avec le secours, il a pu
        // ne presque rien coûter. Si sa branche devient la meilleure, il sera demandé.
        let parent = &b.header.prev_block;
        let work = n.tree.work(parent).zip(n.tree.height_of(parent));
        let work = work.map(|(w, h)| w.add(crate::headertree::header_work(h + 1, &b.header)));
        // De même sur une branche refusée.
        let useless = work.is_some_and(|w| Some(w) < n.tree.work(&n.tree.active_tip()))
            || (work.is_some() && n.tree.is_refused(&b.header.prev_block));
        if !requested && useless && !chainstate::wanted(&n.tree, &hash) {
            return self.request_blocks(&n, now);
        }
        // Pas de priorité pour l'en-tête d'un bloc reçu, contrairement à un bloc miné ici.
        let header = n
            .tree
            .accept_header_from(id, b.header, crate::consensus::now());
        match header {
            Err(HeaderReject::TooManySideHeaders) => return self.request_blocks(&n, now),
            Err(HeaderReject::TimeTooNew) => self.note_too_new(id, b.header.time, now),
            _ => {}
        }
        let mut acts = Vec::new();
        let added = chainstate::add_block(&mut n, b);
        if matches!(added, Ok(_) | Err(BlockReject::Missing(_))) {
            for p in self.peers.values_mut() {
                p.in_flight.remove(&hash);
            }
        }
        match added {
            Ok(BlockOutcome::Connected(change)) => {
                if let Some(p) = self.peers.get_mut(&id) {
                    p.useful = true;
                }
                acts.push(Action::TipChanged);
                acts.extend(self.announce(&n, &change.connected, Some(id)));
            }
            Ok(BlockOutcome::Stored) | Ok(BlockOutcome::Duplicate) => {}
            Err(BlockReject::Invalid(r)) => {
                eprintln!("bloc invalide du pair {id} : {r}");
                return self.ban(id, "bloc-invalide");
            }
            Err(BlockReject::UnknownParent) => {
                let locator = n.tree.locator(&n.tree.best_tip());
                acts.push(Action::Send(
                    id,
                    NetMsg::GetHeaders {
                        locator,
                        stop: [0; 32],
                    },
                ));
            }
            Err(BlockReject::Missing(_)) | Err(BlockReject::Ignored(_)) => {}
            Err(BlockReject::Storage(e)) => eprintln!("stockage du bloc : {e}"),
        }
        acts.extend(self.request_blocks(&n, now));
        acts
    }

    /// Annonce les blocs connectés : en-têtes aux pairs qui le demandent, `inv` du dernier
    /// aux autres. Rien pendant la synchronisation.
    fn announce(
        &self,
        n: &LocalNode,
        connected: &[Hash256],
        except: Option<PeerId>,
    ) -> Vec<Action> {
        let Some(last) = connected.last() else {
            return vec![];
        };
        if !synced(n) {
            return vec![];
        }
        let start = connected.len().saturating_sub(MAX_ANNOUNCE);
        let headers: Vec<_> = connected[start..]
            .iter()
            .filter_map(|h| n.tree.get(h).copied())
            .collect();
        let mut ids: Vec<PeerId> = self.peers.keys().copied().collect();
        ids.sort_unstable();
        ids.into_iter()
            .filter(|pid| Some(*pid) != except)
            .filter(|pid| self.peers[pid].handshake_done && !self.peers[pid].closing)
            .map(|pid| {
                if self.peers[&pid].wants_headers {
                    Action::Send(pid, NetMsg::Headers(headers.clone()))
                } else {
                    Action::Send(
                        pid,
                        NetMsg::Inv(vec![Inv {
                            kind: InvKind::Block,
                            hash: *last,
                        }]),
                    )
                }
            })
            .collect()
    }

    fn on_getdata(&mut self, node: &Mutex<LocalNode>, id: PeerId, invs: Vec<Inv>) -> Vec<Action> {
        let mut n = node.lock().unwrap();
        let p = self.peers.get_mut(&id).unwrap();
        let mut acts = Vec::new();
        let mut not_found = Vec::new();
        let mut served_tx = 0;
        let mut bytes = p.queued.load(Ordering::SeqCst);
        let mut seen = HashSet::new();
        for inv in invs.into_iter().take(MAX_GETDATA) {
            if !seen.insert(inv.hash) {
                continue;
            }
            match inv.kind {
                InvKind::Block => {
                    if p.serving.len() < MAX_BLOCKS_SERVED && !p.serving.contains(&inv.hash) {
                        p.serving.push_back(inv.hash);
                    }
                }
                InvKind::Tx if served_tx >= MAX_TX_REQUEST || bytes >= SERVE_AHEAD => {}
                InvKind::Tx => match n.mempool.get(&inv.hash) {
                    Some(e) => {
                        served_tx += 1;
                        bytes += e.weight; // majore la taille
                        acts.push(Action::Send(id, NetMsg::Tx(e.tx.clone())));
                    }
                    None => not_found.push(inv),
                },
            }
        }
        if !not_found.is_empty() {
            acts.push(Action::Send(id, NetMsg::NotFound(not_found)));
        }
        acts.extend(self.serve_blocks(&mut n, id));
        acts
    }

    /// Envoie la suite des blocs demandés, tant que le pair lit ce qu'il a déjà reçu.
    fn serve_blocks(&mut self, n: &mut LocalNode, id: PeerId) -> Vec<Action> {
        let p = self.peers.get_mut(&id).unwrap();
        if p.closing {
            return vec![];
        }
        let mut bytes = p.queued.load(Ordering::SeqCst);
        let mut acts = Vec::new();
        while bytes < SERVE_AHEAD {
            let Some(hash) = p.serving.pop_front() else {
                break;
            };
            let active_h = n
                .tree
                .height_of(&hash)
                .filter(|h| n.tree.active_hash_at(*h) == Some(hash));
            let block = match active_h {
                Some(h) => n
                    .blocks
                    .get(h)
                    .ok()
                    .flatten()
                    .and_then(|raw| Block::parse(&raw).ok()),
                None => n.side_blocks.get(&hash),
            };
            acts.push(Action::Send(
                id,
                match block {
                    Some(b) => {
                        bytes += b.weight(); // majore la taille
                        NetMsg::Block(b)
                    }
                    None => NetMsg::NotFound(vec![Inv {
                        kind: InvKind::Block,
                        hash,
                    }]),
                },
            ));
        }
        acts
    }

    /// Suite des blocs demandés par les pairs qui ont fini de lire les précédents.
    pub fn serve_pending(&mut self, node: &Mutex<LocalNode>) -> Vec<Action> {
        let mut ids: Vec<PeerId> = self
            .peers
            .iter()
            .filter(|(_, p)| !p.serving.is_empty() && p.queued.load(Ordering::SeqCst) < SERVE_AHEAD)
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        ids.into_iter()
            .flat_map(|id| self.serve_blocks(&mut node.lock().unwrap(), id))
            .collect()
    }

    fn on_inv(&mut self, node: &Mutex<LocalNode>, id: PeerId, invs: Vec<Inv>) -> Vec<Action> {
        let n = node.lock().unwrap();
        let mut unknown_block = false;
        let mut want_tx = Vec::new();
        let tx_ok = synced(&n);
        for inv in invs {
            match inv.kind {
                InvKind::Block => {
                    if n.tree.get(&inv.hash).is_none() {
                        unknown_block = true;
                    } else if let Some(p) = self.peers.get_mut(&id) {
                        p.last_known = Some(inv.hash);
                    }
                }
                InvKind::Tx => {
                    if tx_ok && want_tx.len() < MAX_TX_REQUEST && !n.mempool.contains(&inv.hash) {
                        want_tx.push(inv);
                    }
                }
            }
        }
        let mut acts = Vec::new();
        if unknown_block {
            acts.push(Action::Send(
                id,
                NetMsg::GetHeaders {
                    locator: n.tree.locator(&n.tree.best_tip()),
                    stop: [0; 32],
                },
            ));
        }
        if !want_tx.is_empty() {
            acts.push(Action::Send(id, NetMsg::GetData(want_tx)));
        }
        acts
    }

    fn on_tx(
        &mut self,
        node: &Mutex<LocalNode>,
        id: PeerId,
        tx: crate::tx::Transaction,
        now: Instant,
    ) -> Vec<Action> {
        if crate::utxo::check_transaction(&tx).is_err() {
            return self.ban(id, "transaction-invalide");
        }
        let mut n = node.lock().unwrap();
        let txid = tx.txid();
        if n.mempool.contains(&txid) {
            return vec![];
        }
        let LocalNode {
            headers,
            utxo,
            mempool,
            ..
        } = &mut *n;
        let height = utxo.height();
        let mtp = HeaderHistory::median_time_past(headers, height);
        match mempool.accept_tx(tx, &mut UtxoReadView(utxo), height, mtp) {
            Ok(txid) => {
                self.peers.get_mut(&id).unwrap().useful = true;
                vec![Action::Broadcast {
                    msg: NetMsg::Inv(vec![Inv {
                        kind: InvKind::Tx,
                        hash: txid,
                    }]),
                    except: Some(id),
                }]
            }
            // Longue à vérifier et refusée à la fin : un nœud honnête, qui vérifie avant de
            // relayer, n'en envoie jamais.
            Err(crate::mempool::BAD_SCRIPT) => {
                drop(n);
                self.ban(id, "script-invalide")
            }
            // Tout aussi longue à vérifier, mais peut venir d'un nœud honnête aux règles de
            // relais différentes : quelques-unes sont tolérées.
            Err(crate::mempool::ODD_SCRIPT) => {
                drop(n);
                // Les visiteurs d'un relais sont comptés ensemble : revenir ne remet pas à zéro.
                let ip = self.peers[&id].addr.ip();
                let ip = if is_relayed(&ip) {
                    RELAY_HOST
                } else {
                    host(ip)
                };
                let count = self.count_odd_tx(ip, now);
                if count > MAX_ODD_TXS {
                    return self.ban(id, "transactions-non-standard");
                }
                vec![]
            }
            Err(_) => vec![],
        }
    }

    fn count_odd_tx(&mut self, ip: IpAddr, now: Instant) -> u32 {
        let minutes = |since: Instant| (now.saturating_duration_since(since).as_secs() / 60) as u32;
        if self.odd_txs.len() >= MAX_ODD_HOSTS {
            self.odd_txs.retain(|_, (n, since)| *n > minutes(*since));
            if self.odd_txs.len() >= MAX_ODD_HOSTS {
                self.odd_txs.clear();
            }
        }
        let (count, since) = self.odd_txs.entry(ip).or_insert((0, now));
        let gone = minutes(*since);
        *count = (count.saturating_sub(gone) + 1).min(MAX_ODD_TXS + 1);
        *since += Duration::from_secs(60 * gone as u64);
        *count
    }

    /// Assez bien relié pour rendre des blocs définitifs : un pair donné par `--peer` et appelé, ou
    /// un pair de la maison, sinon deux pairs que ce nœud a appelés, dans des réseaux différents. Un inconnu qui
    /// se connecte ici ne prouve rien, ni un pair qui suit une autre chaîne.
    ///
    /// Une chaîne plus lourde annoncée sans ses blocs n'y change rien exprès : la retenir suffirait
    /// à suspendre la protection aussi longtemps que voulu.
    fn well_connected(&self, n: &LocalNode) -> bool {
        let mut groups = HashSet::new();
        self.peers
            .values()
            .filter(|p| p.handshake_done && !p.closing)
            .filter(|p| p.last_known.is_none_or(|h| n.tree.is_active(&h)))
            .any(|p| {
                let ip = p.addr.ip().to_canonical();
                if p.inbound {
                    // Ceux de la maison, qui peuvent être seuls à pouvoir appeler l'autre.
                    return crate::addrbook::is_home(&ip);
                }
                if self.trusted.contains(&ip) || crate::addrbook::is_home(&ip) {
                    return true;
                }
                groups.insert(crate::addrbook::group(&ip)) && groups.len() >= 2
            })
    }

    /// Tenue périodique : délais de poignée de main, silence, ping, blocs en retard
    /// (redemandés à d'autres pairs).
    pub fn on_tick(&mut self, node: &Mutex<LocalNode>, now: Instant) -> Vec<Action> {
        let t = self.timeouts;
        let mut acts = Vec::new();
        let mut ids: Vec<PeerId> = self.peers.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            let p = &self.peers[&id];
            if p.closing {
                continue;
            }
            let stalled = p
                .in_flight
                .values()
                .any(|at| now.duration_since(p.last_block.max(*at)) > t.block_stall);
            if (!p.handshake_done && now.duration_since(p.connected_at) > t.handshake)
                || now.duration_since(p.last_recv) > t.silent
                || stalled
            {
                acts.extend(self.disconnect(id));
                continue;
            }
            if p.handshake_done && now.duration_since(p.last_ping) >= t.ping_every {
                let nonce = random_nonce();
                let p = self.peers.get_mut(&id).unwrap();
                p.last_ping = now;
                p.ping_nonce = Some(nonce);
                acts.push(Action::Send(id, NetMsg::Ping(nonce)));
            }
        }
        let mut n = node.lock().unwrap();
        let connected = self.well_connected(&n);
        let LocalNode { finality, tree, .. } = &mut *n;
        finality.tick(tree, now, connected);
        for (id, p) in self.peers.iter_mut() {
            let due = |at: Instant| now.saturating_duration_since(at) >= TOO_NEW_RETRY;
            if p.handshake_done && !p.closing && p.too_new.is_some_and(due) {
                p.too_new = None;
                acts.push(Action::Send(
                    *id,
                    NetMsg::GetHeaders {
                        locator: n.tree.locator(&n.tree.best_tip()),
                        stop: [0; 32],
                    },
                ));
            }
        }
        let choice = n.tree.chosen();
        let changed = chainstate::retry(&mut n).is_some();
        if n.tree.chosen() != choice {
            let LocalNode { finality, tree, .. } = &mut *n;
            if let Err(e) = finality.save(tree) {
                eprintln!("chaîne choisie pas enregistrée : {e}");
            }
        }
        if changed {
            acts.push(Action::TipChanged);
        }
        if now.duration_since(self.last_reannounce) >= t.reannounce {
            self.last_reannounce = now;
            let known = known_txids(&mut n);
            if !known.is_empty() {
                acts.push(Action::Broadcast {
                    msg: tx_inv(&known),
                    except: None,
                });
            }
        }
        acts.extend(self.reassign_late_blocks(&n, now));
        acts.extend(self.request_blocks(&n, now));
        acts
    }

    /// Demande les blocs promis depuis trop longtemps à un autre pair qui les a et qui a de la
    /// place. Le pair en retard n'est pas coupé : il est peut-être seulement lent.
    fn reassign_late_blocks(&mut self, n: &LocalNode, now: Instant) -> Vec<Action> {
        let limit = self.timeouts.block_stall * MAX_STALLS;
        let mut late: Vec<(PeerId, Hash256)> = Vec::new();
        for (id, p) in &self.peers {
            for (hash, at) in &p.in_flight {
                if now.duration_since(*at) > limit {
                    late.push((*id, *hash));
                }
            }
        }
        let mut acts = Vec::new();
        for (id, hash) in late {
            let other = self
                .peers
                .iter()
                .filter(|(o, q)| {
                    **o != id
                        && q.handshake_done
                        && !q.closing
                        && q.in_flight.len() < BLOCKS_IN_FLIGHT_PER_PEER
                        && q.has(&n.tree, &hash)
                })
                .min_by_key(|(o, q)| (q.in_flight.len(), **o))
                .map(|(o, _)| *o);
            if let Some(o) = other {
                self.peers.get_mut(&id).unwrap().in_flight.remove(&hash);
                self.peers.get_mut(&o).unwrap().in_flight.insert(hash, now);
                acts.push(Action::Send(
                    o,
                    NetMsg::GetData(vec![Inv {
                        kind: InvKind::Block,
                        hash,
                    }]),
                ));
            }
        }
        acts
    }

    /// Une connexion sortante vers `addr` a échoué. L'échec ne compte que si un pair joint par
    /// le même réseau vient de répondre : sinon la panne est peut-être la nôtre, et elle ne
    /// doit pas vider le carnet d'adresses.
    pub fn on_connect_failed(&mut self, addr: SocketAddr, now: Instant) {
        let fresh = self.timeouts.ping_every + self.timeouts.handshake;
        let network_ok = self.peers.values().any(|p| {
            p.handshake_done
                && same_network(&p.addr.ip(), &addr.ip())
                && now.duration_since(p.last_recv) <= fresh
        });
        if network_ok {
            self.book.mark_failed(addr);
        }
    }

    /// Annonce les blocs minés ici (Stratum, `generate`) en attente dans `pending_relay`,
    /// puis les transactions entrées par le RPC (`pending_tx_relay`).
    pub fn on_local_block(&mut self, node: &Mutex<LocalNode>) -> Vec<Action> {
        let mut n = node.lock().unwrap();
        let pending = std::mem::take(&mut n.pending_relay);
        let txids = std::mem::take(&mut n.pending_tx_relay);
        let mut acts = Vec::new();
        if !pending.is_empty() {
            let hashes: Vec<Hash256> = pending.iter().map(|b| b.header.hash()).collect();
            acts.push(Action::TipChanged);
            acts.extend(self.announce(&n, &hashes, None));
        }
        for chunk in txids.chunks(crate::p2p::MAX_INV) {
            acts.push(Action::Broadcast {
                msg: tx_inv(chunk),
                except: None,
            });
        }
        acts
    }
}

/// Calcule d'avance les preuves RandomX d'un lot d'en-têtes, sans tenir aucun verrou : le nœud et les
/// autres pairs continuent. Les preuves justes sont retenues (`randomx::check`) ; le reste est jugé
/// ensuite, dans l'ordre, par l'arbre des en-têtes.
pub fn prove(node: &Mutex<LocalNode>, hs: &[crate::header::BlockHeader]) {
    use crate::consensus::{algo, Algo};
    use crate::pow::U256;
    let Some((_, limit)) = crate::params::cpu() else {
        return;
    };
    let mut todo = Vec::new();
    {
        let n = node.lock().unwrap();
        let Some(parent) = hs.first().map(|h| h.prev_block) else {
            return;
        };
        let Some(below) = n.tree.height_of(&parent) else {
            return;
        };
        let (mut prev, mut hashes) = (parent, Vec::with_capacity(hs.len()));
        for (height, h) in (below + 1..).zip(hs) {
            // Une cible trop facile sera refusée : ne rien calculer pour elle.
            let easy = U256::from_compact(h.bits) > U256::from_compact(limit);
            if h.prev_block != prev || easy && algo(height, h.version) == Some(Algo::RandomX) {
                break;
            }
            prev = h.hash();
            hashes.push(prev);
            if algo(height, h.version) != Some(Algo::RandomX) || n.tree.get(&prev).is_some() {
                continue;
            }
            let seed = crate::randomx::seed_height(height);
            let seed = match seed.checked_sub(below + 1) {
                Some(i) => hashes.get(i as usize).copied(),
                None => n.tree.ancestor(&parent, seed),
            };
            let Some(seed) = seed else { break };
            todo.push((*h, seed));
        }
    }
    for (h, seed) in todo {
        if crate::randomx::check(&h, &seed) != Ok(true) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addrbook::AddrBook;
    use crate::chainstate::testutil::{block_on, g, grow, temp_dir};
    use crate::header::BlockHeader;
    use crate::mining::{LocalTemplateSource, TemplateSource};
    use crate::node::open_node;
    use crate::p2p::{Inv, InvKind, NetMsg, VersionMsg, PROTOCOL_VERSION, SERVICES};
    use crate::params;
    use crate::tx::{OutPoint, Transaction, TxIn, TxOut};
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    struct Side {
        proto: Protocol,
        node: Arc<Mutex<LocalNode>>,
        dir: std::path::PathBuf,
    }

    impl Drop for Side {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn side(name: &str, blocks: usize) -> Side {
        let dir = temp_dir(&format!("pl-{name}"));
        let mut n = open_node(&dir).unwrap();
        if blocks > 0 {
            grow(&mut n, g(), blocks, 1);
        }
        let proto = Protocol::new(AddrBook::load(&dir.join("peers.dat")), None);
        Side {
            proto,
            node: Arc::new(Mutex::new(n)),
            dir,
        }
    }

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    /// Passe par l'encodage, comme sur le fil.
    fn wire(m: &NetMsg) -> NetMsg {
        NetMsg::decode(m.command(), &m.encode()).unwrap()
    }

    fn version(nonce: u64) -> NetMsg {
        NetMsg::Version(VersionMsg {
            version: PROTOCOL_VERSION,
            services: SERVICES,
            timestamp: 1_800_000_000,
            addr_from: None,
            nonce,
            user_agent: "/test/".into(),
            start_height: 0,
            relay: true,
        })
    }

    /// Pair `id` (entrant) qui a terminé la poignée de main avec `s`.
    fn handshake(s: &mut Side, id: PeerId, peer: &str, t: Instant) {
        s.proto.on_connected(&s.node, id, addr(peer), true, t);
        s.proto.on_message(&s.node, id, version(1000 + id), t);
        s.proto.on_message(&s.node, id, NetMsg::Verack, t);
        assert!(s.proto.peer(id).unwrap().handshake_done);
    }

    fn sends(acts: &[Action], to: PeerId) -> Vec<NetMsg> {
        acts.iter()
            .filter_map(|a| match a {
                Action::Send(id, m) if *id == to => Some(m.clone()),
                _ => None,
            })
            .collect()
    }

    /// Relie `a` (sortant) à `b` (entrant) et échange les messages jusqu'au calme.
    /// Chacun voit l'autre comme le pair 1. Renvoie les actions autres que les envois.
    fn connect_and_pump(a: &mut Side, b: &mut Side) -> Vec<Action> {
        let t = Instant::now();
        let mut queue: std::collections::VecDeque<(bool, NetMsg)> = Default::default();
        let mut other = Vec::new();
        b.proto
            .on_connected(&b.node, 1, addr("127.0.0.1:50001"), true, t);
        let first = a
            .proto
            .on_connected(&a.node, 1, addr("127.0.0.1:50002"), false, t);
        let route = |acts: Vec<Action>,
                     to_b: bool,
                     q: &mut std::collections::VecDeque<(bool, NetMsg)>,
                     other: &mut Vec<Action>| {
            for act in acts {
                match act {
                    Action::Send(1, m) => q.push_back((to_b, wire(&m))),
                    Action::Broadcast { msg, except } if except != Some(1) => {
                        q.push_back((to_b, wire(&msg)))
                    }
                    Action::Broadcast { .. } => {}
                    o => other.push(o),
                }
            }
        };
        route(first, true, &mut queue, &mut other);
        let mut steps = 0;
        while let Some((to_b, m)) = queue.pop_front() {
            steps += 1;
            assert!(steps < 20_000, "pas de calme");
            if to_b {
                let acts = b.proto.on_message(&b.node, 1, m, t);
                route(acts, false, &mut queue, &mut other);
            } else {
                let acts = a.proto.on_message(&a.node, 1, m, t);
                route(acts, true, &mut queue, &mut other);
            }
        }
        other
    }

    #[test]
    fn handshake_then_getheaders() {
        let mut a = side("hs", 0);
        let t = Instant::now();
        let acts = a
            .proto
            .on_connected(&a.node, 1, addr("203.0.113.5:39735"), false, t);
        assert!(matches!(sends(&acts, 1).as_slice(), [NetMsg::Version(_)]));
        let acts = a.proto.on_message(&a.node, 1, version(77), t);
        assert_eq!(sends(&acts, 1), vec![NetMsg::Verack]);
        let acts = a.proto.on_message(&a.node, 1, NetMsg::Verack, t);
        let got = sends(&acts, 1);
        assert!(got.contains(&NetMsg::SendHeaders));
        assert!(got.contains(&NetMsg::GetAddr));
        assert!(got.iter().any(|m| matches!(m, NetMsg::GetHeaders { .. })));
        // Le pair sortant qui a répondu devient une bonne adresse.
        assert_eq!(a.proto.book.candidates(1), vec![addr("203.0.113.5:39735")]);
        // Un pair entrant qui parle avant la poignée de main est coupé.
        a.proto
            .on_connected(&a.node, 2, addr("203.0.113.6:5000"), true, t);
        let acts = a.proto.on_message(&a.node, 2, NetMsg::Ping(1), t);
        assert!(acts.contains(&Action::Disconnect(2)));
        // Connexion à soi-même : coupée.
        a.proto
            .on_connected(&a.node, 3, addr("127.0.0.1:1"), true, t);
        let acts = a.proto.on_message(&a.node, 3, version(a.proto.nonce()), t);
        assert!(acts.contains(&Action::Disconnect(3)));
        // Un pair entrant reçoit notre version, puis verack.
        a.proto
            .on_connected(&a.node, 4, addr("203.0.113.8:5000"), true, t);
        let acts = a.proto.on_message(&a.node, 4, version(5), t);
        let got = sends(&acts, 4);
        assert!(
            matches!(got.as_slice(), [NetMsg::Version(_), NetMsg::Verack]),
            "{got:?}"
        );
    }

    #[test]
    fn relay_visitor_cannot_tell_which_node_answers() {
        let mut a = side("relaynonce", 0);
        a.proto.listen = Some(addr("192.168.1.22:39735"));
        let t = Instant::now();
        let mut answer = |id: PeerId, from: &str, nonce: u64| {
            a.proto.on_connected(&a.node, id, addr(from), true, t);
            let acts = a.proto.on_message(&a.node, id, version(nonce), t);
            let Some(NetMsg::Version(v)) = sends(&acts, id).into_iter().next() else {
                panic!("{acts:?}")
            };
            v
        };
        let direct = answer(1, "203.0.113.5:5000", 7);
        let relayed = answer(2, "240.0.0.2:5000", 8);
        assert_ne!(direct.nonce, relayed.nonce);
        assert_eq!(relayed.addr_from, None);
        // Répéter l'identifiant vu de l'autre côté ne change pas la réponse.
        answer(3, "240.0.0.3:5000", direct.nonce);
        answer(4, "203.0.113.6:5000", relayed.nonce);
        // Ni quand c'est lui qui appelle.
        a.proto
            .on_connected(&a.node, 5, addr("203.0.113.9:1"), false, t);
        let acts = a.proto.on_message(&a.node, 5, version(relayed.nonce), t);
        assert!(!acts.contains(&Action::Disconnect(5)));
    }

    #[test]
    fn fresh_node_syncs_from_peer() {
        let mut a = side("sync-a", 0);
        let mut b = side("sync-b", 30);
        let other = connect_and_pump(&mut a, &mut b);
        assert!(other.contains(&Action::TipChanged));
        let (na, nb) = (a.node.lock().unwrap(), b.node.lock().unwrap());
        assert_eq!(na.utxo.height(), 30);
        assert_eq!(na.utxo.tip(), nb.utxo.tip());
        assert!(!other
            .iter()
            .any(|x| matches!(x, Action::Ban(..) | Action::Disconnect(_))));
    }

    #[test]
    fn serves_headers_and_blocks() {
        let mut b = side("serve", 30);
        let t = Instant::now();
        handshake(&mut b, 1, "203.0.113.5:5000", t);
        let acts = b.proto.on_message(
            &b.node,
            1,
            NetMsg::GetHeaders {
                locator: vec![g()],
                stop: [0; 32],
            },
            t,
        );
        let got = sends(&acts, 1);
        let NetMsg::Headers(hs) = &got[0] else {
            panic!("{got:?}")
        };
        assert_eq!(hs.len(), 30);
        let h5 = hs[4].hash();
        let acts = b.proto.on_message(
            &b.node,
            1,
            NetMsg::GetData(vec![
                Inv {
                    kind: InvKind::Block,
                    hash: h5,
                },
                Inv {
                    kind: InvKind::Block,
                    hash: [9; 32],
                },
            ]),
            t,
        );
        let got = sends(&acts, 1);
        assert!(matches!(&got[0], NetMsg::Block(blk) if blk.header.hash() == h5));
        assert_eq!(
            got[1],
            NetMsg::NotFound(vec![Inv {
                kind: InvKind::Block,
                hash: [9; 32]
            }])
        );
    }

    #[test]
    fn new_block_is_announced() {
        let mut a = side("announce", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        handshake(&mut a, 2, "203.0.113.6:5000", t);
        a.proto.on_message(&a.node, 1, NetMsg::SendHeaders, t);
        let blk = block_on(&a.node.lock().unwrap(), &g(), vec![], 9);
        LocalTemplateSource::new(Arc::clone(&a.node))
            .submit_block(&blk)
            .unwrap();
        let acts = a.proto.on_local_block(&a.node);
        assert!(acts.contains(&Action::TipChanged));
        assert_eq!(sends(&acts, 1), vec![NetMsg::Headers(vec![blk.header])]);
        assert_eq!(
            sends(&acts, 2),
            vec![NetMsg::Inv(vec![Inv {
                kind: InvKind::Block,
                hash: blk.header.hash()
            }])]
        );
        assert!(a.node.lock().unwrap().pending_relay.is_empty());
    }

    fn spend(prev: &Transaction, value: i64) -> Transaction {
        Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: prev.txid(),
                    vout: 0,
                },
                script_sig: vec![],
                sequence: 0xffff_ffff,
            }],
            outputs: vec![TxOut {
                value,
                script_pubkey: crate::address::p2wpkh_script(&[5; 20]),
            }],
            witnesses: vec![],
            lock_time: 0,
        }
    }

    #[test]
    fn withheld_headers_stop_neither_downloads_nor_announces() {
        let mut a = side("withheld", 3);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        handshake(&mut a, 2, "203.0.113.6:5000", t);
        a.proto.on_message(&a.node, 2, NetMsg::SendHeaders, t);
        let (hidden, honest, ours) = {
            let mut n = a.node.lock().unwrap();
            let base = n.tree.active_tip();
            let first = block_on(&n, &base, vec![], 9).header;
            n.tree
                .accept_header(first, crate::consensus::now())
                .unwrap();
            let second = block_on(&n, &first.hash(), vec![], 9).header;
            let honest = block_on(&n, &base, vec![], 2);
            (vec![first, second], honest, block_on(&n, &base, vec![], 1))
        };
        a.proto.on_message(&a.node, 1, NetMsg::Headers(hidden), t);
        // Le pair 2 propose une autre branche, meilleure que la nôtre : demandée aussi.
        let acts = a
            .proto
            .on_message(&a.node, 2, NetMsg::Headers(vec![honest.header]), t);
        assert!(
            acts.contains(&Action::Send(
                2,
                NetMsg::GetData(vec![Inv {
                    kind: InvKind::Block,
                    hash: honest.header.hash()
                }])
            )),
            "{acts:?}"
        );
        // Un bloc miné ici est annoncé tout de suite.
        LocalTemplateSource::new(Arc::clone(&a.node))
            .submit_block(&ours)
            .unwrap();
        let acts = a.proto.on_local_block(&a.node);
        assert!(
            acts.contains(&Action::Send(2, NetMsg::Headers(vec![ours.header]))),
            "{acts:?}"
        );
    }

    #[test]
    fn repeated_getdata_is_served_once() {
        let mut a = side("getdatadup", 102);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let (tx, tip) = {
            let mut n = a.node.lock().unwrap();
            let b1 = Block::parse(&n.blocks.get(1).unwrap().unwrap()).unwrap();
            (spend(&b1.txs[0], 49 * params::COIN), n.utxo.tip())
        };
        a.proto.on_message(&a.node, 1, NetMsg::Tx(tx.clone()), t);
        let ask = |kind, hash| NetMsg::GetData(vec![Inv { kind, hash }; 50_000]);
        for m in [ask(InvKind::Tx, tx.txid()), ask(InvKind::Block, tip)] {
            assert_eq!(a.proto.on_message(&a.node, 1, m, t).len(), 1);
        }
    }

    #[test]
    fn notfound_is_not_asked_again_to_the_same_peer() {
        let b = side("nf-src", 1);
        let mut a = side("nf", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let h = {
            let n = b.node.lock().unwrap();
            *n.tree.get(&n.tree.active_tip()).unwrap()
        };
        let acts = a.proto.on_message(&a.node, 1, NetMsg::Headers(vec![h]), t);
        let inv = Inv {
            kind: InvKind::Block,
            hash: h.hash(),
        };
        assert!(acts.contains(&Action::Send(1, NetMsg::GetData(vec![inv.clone()]))));
        let acts = a
            .proto
            .on_message(&a.node, 1, NetMsg::NotFound(vec![inv.clone()]), t);
        assert!(acts.is_empty(), "{acts:?}");
        // Le pair l'annonce de nouveau : redemandé.
        let acts = a.proto.on_message(&a.node, 1, NetMsg::Headers(vec![h]), t);
        assert!(acts.contains(&Action::Send(1, NetMsg::GetData(vec![inv]))));
    }

    #[test]
    fn local_tx_is_announced() {
        // Transaction entrée par le RPC (portefeuille local) : annoncée à tous les pairs.
        let mut a = side("localtx", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let txid = [7u8; 32];
        a.node.lock().unwrap().pending_tx_relay.push(txid);
        let acts = a.proto.on_local_block(&a.node);
        assert_eq!(
            acts,
            vec![Action::Broadcast {
                msg: NetMsg::Inv(vec![Inv {
                    kind: InvKind::Tx,
                    hash: txid
                }]),
                except: None
            }]
        );
        assert!(a.node.lock().unwrap().pending_tx_relay.is_empty());
        assert!(a.proto.on_local_block(&a.node).is_empty());
    }

    #[test]
    fn tx_relay() {
        let mut a = side("tx", 102);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        handshake(&mut a, 2, "203.0.113.6:5000", t);
        let (cb1, cb2) = {
            let mut n = a.node.lock().unwrap();
            let b1 = crate::block::Block::parse(&n.blocks.get(1).unwrap().unwrap()).unwrap();
            let b2 = crate::block::Block::parse(&n.blocks.get(2).unwrap().unwrap()).unwrap();
            (b1.txs[0].clone(), b2.txs[0].clone())
        };
        let tx = spend(&cb1, 49 * params::COIN);
        let acts = a.proto.on_message(&a.node, 1, NetMsg::Tx(tx.clone()), t);
        assert!(a.node.lock().unwrap().mempool.contains(&tx.txid()));
        assert!(acts.contains(&Action::Broadcast {
            msg: NetMsg::Inv(vec![Inv {
                kind: InvKind::Tx,
                hash: tx.txid()
            }]),
            except: Some(1)
        }));
        // Refus de politique (sans frais) : pas de bannissement.
        let free = spend(&cb2, 50 * params::COIN);
        let acts = a.proto.on_message(&a.node, 1, NetMsg::Tx(free), t);
        assert!(
            !acts.iter().any(|x| matches!(x, Action::Ban(..))),
            "{acts:?}"
        );
        // Transaction invalide par consensus (entrée en double) : bannissement.
        let mut dup = spend(&cb2, params::COIN);
        dup.inputs.push(dup.inputs[0].clone());
        let acts = a.proto.on_message(&a.node, 2, NetMsg::Tx(dup), t);
        assert!(
            acts.iter().any(|x| matches!(x, Action::Ban(2, _))),
            "{acts:?}"
        );
        // Un pair demande la transaction annoncée : il la reçoit.
        let acts = a.proto.on_message(
            &a.node,
            1,
            NetMsg::GetData(vec![Inv {
                kind: InvKind::Tx,
                hash: tx.txid(),
            }]),
            t,
        );
        assert_eq!(sends(&acts, 1), vec![NetMsg::Tx(tx)]);
        // Le pair banni n'est plus écouté.
        assert!(a
            .proto
            .on_message(&a.node, 2, NetMsg::Ping(1), t)
            .is_empty());
    }

    #[test]
    fn invalid_header_bans() {
        let mut a = side("badhdr", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let mut h = BlockHeader {
            version: 0x2000_0000,
            prev_block: g(),
            merkle_root: [1; 32],
            time: BlockHeader::genesis().time + 60,
            bits: 0x2000ffff,
            nonce: 0,
        };
        while !h.check_pow() {
            h.nonce += 1;
        }
        let acts = a.proto.on_message(&a.node, 1, NetMsg::Headers(vec![h]), t);
        assert!(acts.contains(&Action::Ban(1, "bad-diffbits")), "{acts:?}");
    }

    /// Suite de blocs alternés au-dessus du genesis ; les preuves RandomX sont fausses si `lie`.
    fn alternate(node: &Mutex<LocalNode>, n: u32, lie: bool) -> Vec<BlockHeader> {
        use crate::consensus::{algo, required_bits_of, Algo};
        let now = crate::consensus::now();
        let mut tree = crate::headertree::HeaderTree::new_genesis();
        let (mut tip, mut out) = (g(), Vec::new());
        let seed = g();
        assert_eq!(node.lock().unwrap().tree.best_tip(), seed);
        for height in 1..=n {
            let version = if height >= 4 && height % 2 == 0 {
                0x2000_0200
            } else {
                0x2000_0000
            };
            let time = BlockHeader::genesis().time + height * 60;
            let mut hist = crate::headertree::BranchHistory::new(&tree, tip);
            let kind = algo(height, version).unwrap();
            let bits = required_bits_of(&mut hist, height - 1, time, kind)
                .unwrap()
                .0;
            let mut h = BlockHeader {
                version,
                prev_block: tip,
                merkle_root: [1; 32],
                time,
                bits,
                nonce: 0,
            };
            let good = |h: &BlockHeader| match kind {
                Algo::Sha256d => h.check_pow(),
                Algo::RandomX => crate::randomx::check(h, &seed).unwrap() != lie,
            };
            while !good(&h) {
                h.nonce += 1;
            }
            tip = match lie {
                true => tree.insert_unchecked(h, crate::headertree::block_work(bits)),
                false => {
                    tree.accept_header(h, now).unwrap();
                    h.hash()
                }
            };
            out.push(h);
        }
        out
    }

    #[test]
    fn false_randomx_header_bans_after_two_hashes() {
        params::TEST_CPU.with(|c| c.set(Some((4, 0x207f_ffff))));
        let mut a = side("badrx", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let hs = alternate(&a.node, 60, true);
        let before = crate::randomx::COUNT.with(|c| c.get());
        prove(&a.node, &hs);
        let acts = a.proto.on_message(&a.node, 1, NetMsg::Headers(hs), t);
        assert!(acts.contains(&Action::Ban(1, "high-hash")), "{acts:?}");
        assert_eq!(crate::randomx::COUNT.with(|c| c.get()) - before, 2);
    }

    #[test]
    fn proofs_of_a_batch_are_computed_once() {
        params::TEST_CPU.with(|c| c.set(Some((4, 0x207f_ffff))));
        let mut a = side("goodrx", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let hs = alternate(&a.node, 40, false);
        prove(&a.node, &hs);
        let before = crate::randomx::COUNT.with(|c| c.get());
        a.proto
            .on_message(&a.node, 1, NetMsg::Headers(hs.clone()), t);
        assert_eq!(a.node.lock().unwrap().tree.best_tip(), hs[39].hash());
        assert_eq!(crate::randomx::COUNT.with(|c| c.get()), before);
    }

    #[test]
    fn invalid_block_bans() {
        let mut a = side("badblk", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let mut blk = block_on(&a.node.lock().unwrap(), &g(), vec![], 3);
        blk.txs[0].outputs[0].value = 51 * params::COIN;
        blk.header.merkle_root = blk.compute_merkle_root().0;
        while !blk.header.check_pow() {
            blk.header.nonce += 1;
        }
        let acts = a.proto.on_message(&a.node, 1, NetMsg::Block(blk), t);
        assert!(
            acts.iter().any(|x| matches!(x, Action::Ban(1, _))),
            "{acts:?}"
        );
        assert_eq!(a.node.lock().unwrap().utxo.height(), 0);
    }

    #[test]
    fn stalled_peer_blocks_reassigned() {
        let src = side("stall-src", 5);
        let mut a = side("stall", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        handshake(&mut a, 2, "203.0.113.6:5000", t);
        let headers: Vec<BlockHeader> = {
            let n = src.node.lock().unwrap();
            (1..=5)
                .map(|h| *n.tree.get(&n.tree.active_hash_at(h).unwrap()).unwrap())
                .collect()
        };
        let acts = a
            .proto
            .on_message(&a.node, 1, NetMsg::Headers(headers.clone()), t);
        let asked: Vec<Inv> = sends(&acts, 1)
            .into_iter()
            .find_map(|m| match m {
                NetMsg::GetData(i) => Some(i),
                _ => None,
            })
            .expect("blocs demandés à 1");
        assert_eq!(asked.len(), 5);
        let acts = a.proto.on_message(&a.node, 2, NetMsg::Headers(headers), t);
        assert!(!sends(&acts, 2)
            .iter()
            .any(|m| matches!(m, NetMsg::GetData(_))));
        let acts = a.proto.on_tick(&a.node, t + Duration::from_secs(61));
        assert!(acts.contains(&Action::Disconnect(1)), "{acts:?}");
        assert!(
            sends(&acts, 2).contains(&NetMsg::GetData(asked)),
            "{acts:?}"
        );
    }

    #[test]
    fn inv_flood_bounded() {
        let mut a = side("flood", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let blocks: Vec<Inv> = (0..50_000u32)
            .map(|i| {
                let mut hash = [0u8; 32];
                hash[..4].copy_from_slice(&i.to_le_bytes());
                Inv {
                    kind: InvKind::Block,
                    hash,
                }
            })
            .collect();
        let acts = a.proto.on_message(&a.node, 1, NetMsg::Inv(blocks), t);
        let got = sends(&acts, 1);
        assert!(
            got.iter()
                .filter(|m| matches!(m, NetMsg::GetHeaders { .. }))
                .count()
                <= 1
        );
        assert!(!got.iter().any(|m| matches!(m, NetMsg::GetData(_))));
        let txs: Vec<Inv> = (0..50_000u32)
            .map(|i| {
                let mut hash = [1u8; 32];
                hash[..4].copy_from_slice(&i.to_le_bytes());
                Inv {
                    kind: InvKind::Tx,
                    hash,
                }
            })
            .collect();
        let acts = a.proto.on_message(&a.node, 1, NetMsg::Inv(txs), t);
        let asked: usize = sends(&acts, 1)
            .iter()
            .map(|m| match m {
                NetMsg::GetData(i) => i.len(),
                _ => 0,
            })
            .sum();
        assert!(asked <= MAX_TX_REQUEST, "{asked}");
        assert!(a.proto.peer(1).unwrap().in_flight.len() <= BLOCKS_IN_FLIGHT_PER_PEER);
    }

    #[test]
    fn addr_kept_and_served() {
        let mut a = side("addr", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        a.proto.book.add(addr("192.168.1.20:1"));
        a.proto
            .on_message(&a.node, 1, NetMsg::Addr(vec![addr("203.0.113.7:1")]), t);
        assert_eq!(a.proto.book.len(), 2);
        let acts = a.proto.on_message(&a.node, 1, NetMsg::GetAddr, t);
        assert_eq!(
            sends(&acts, 1),
            vec![NetMsg::Addr(vec![addr("203.0.113.7:1")])]
        );
        // Une seule réponse par connexion.
        let acts = a.proto.on_message(&a.node, 1, NetMsg::GetAddr, t);
        assert!(sends(&acts, 1).is_empty());
    }

    #[test]
    fn ping_silence_and_handshake_timeouts() {
        let mut a = side("timeouts", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        a.proto
            .on_connected(&a.node, 2, addr("203.0.113.6:5000"), true, t);
        let acts = a.proto.on_tick(&a.node, t + Duration::from_secs(11));
        assert!(acts.contains(&Action::Disconnect(2)));
        assert!(!acts.contains(&Action::Disconnect(1)));
        let acts = a.proto.on_tick(&a.node, t + Duration::from_secs(121));
        let Some(NetMsg::Ping(nonce)) = sends(&acts, 1).into_iter().next() else {
            panic!("{acts:?}")
        };
        let acts = a.proto.on_message(
            &a.node,
            1,
            NetMsg::Pong(nonce),
            t + Duration::from_secs(122),
        );
        assert!(acts.is_empty());
        let acts = a
            .proto
            .on_tick(&a.node, t + Duration::from_secs(122 + 20 * 60 + 1));
        assert!(acts.contains(&Action::Disconnect(1)));
    }

    #[test]
    fn listener_on_all_interfaces_is_learned() {
        // `--listen 0.0.0.0:39735` : seul le port annoncé compte, l'IP est celle vue d'ici.
        let mut a = side("listenall", 0);
        let t = Instant::now();
        a.proto
            .on_connected(&a.node, 1, addr("203.0.113.5:50000"), true, t);
        let NetMsg::Version(mut v) = version(9) else {
            unreachable!()
        };
        v.addr_from = Some(addr("0.0.0.0:39735"));
        a.proto.on_message(&a.node, 1, wire(&NetMsg::Version(v)), t);
        assert_eq!(a.proto.book.candidates(10), vec![addr("203.0.113.5:39735")]);
    }

    #[test]
    fn huge_getdata_gets_a_small_answer() {
        let mut a = side("hugegetdata", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let invs = (0..50_000u32)
            .map(|i| {
                let mut hash = [7u8; 32];
                hash[..4].copy_from_slice(&i.to_le_bytes());
                Inv {
                    kind: InvKind::Tx,
                    hash,
                }
            })
            .collect();
        let acts = a.proto.on_message(&a.node, 1, NetMsg::GetData(invs), t);
        let size: usize = sends(&acts, 1).iter().map(|m| m.encode().len()).sum();
        assert!(size < 20_000, "{size} octets");
    }

    #[test]
    fn blocks_are_served_as_the_peer_reads_them() {
        let mut a = side("serveahead", 5);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let queued = Arc::new(AtomicUsize::new(SERVE_AHEAD));
        a.proto.set_queue_meter(1, Arc::clone(&queued));
        let invs: Vec<Inv> = (1..=5)
            .map(|h| Inv {
                kind: InvKind::Block,
                hash: a.node.lock().unwrap().tree.active_hash_at(h).unwrap(),
            })
            .collect();
        let acts = a.proto.on_message(&a.node, 1, NetMsg::GetData(invs), t);
        assert!(acts.is_empty(), "file pleine : rien de plus en mémoire");
        assert!(a.proto.serve_pending(&a.node).is_empty());
        queued.store(0, Ordering::SeqCst);
        assert_eq!(sends(&a.proto.serve_pending(&a.node), 1).len(), 5);
        assert!(a.proto.serve_pending(&a.node).is_empty());
    }

    #[test]
    fn network_chain_found_despite_a_long_local_fork() {
        // Le nœud a miné seul plus de blocs que l'arbre ne garde d'en-têtes d'une autre
        // branche : la meilleure chaîne du réseau est quand même découverte puis suivie.
        let mut a = side("longfork-a", 2_100);
        a.node.lock().unwrap().tree.set_max_side(50);
        let mut b = side("longfork-b", 0);
        grow(&mut b.node.lock().unwrap(), g(), 4_300, 2);
        let other = connect_and_pump(&mut a, &mut b);
        assert!(
            !other.iter().any(|x| matches!(x, Action::Ban(..))),
            "{other:?}"
        );
        assert_eq!(
            a.node.lock().unwrap().utxo.tip(),
            b.node.lock().unwrap().utxo.tip()
        );
    }

    #[test]
    fn low_work_branch_does_not_grow_the_tree() {
        let mut a = side("lowwork-a", 200);
        a.node.lock().unwrap().tree.set_max_side(50);
        let mut b = side("lowwork-b", 0);
        grow(&mut b.node.lock().unwrap(), g(), 150, 2);
        let mine = a.node.lock().unwrap().utxo.tip();
        connect_and_pump(&mut a, &mut b);
        let n = a.node.lock().unwrap();
        assert_eq!(n.utxo.tip(), mine);
        assert!(n.tree.len() <= 201 + 50, "{}", n.tree.len());
    }

    #[test]
    fn local_tx_reaches_peers_connected_later() {
        let mut a = side("latetx", 101);
        let t = Instant::now();
        let tx = {
            let mut n = a.node.lock().unwrap();
            n.solo = false;
            let cb = Block::parse(&n.blocks.get(1).unwrap().unwrap()).unwrap();
            Transaction {
                version: 2,
                inputs: vec![TxIn {
                    prevout: OutPoint {
                        txid: cb.txs[0].txid(),
                        vout: 0,
                    },
                    script_sig: vec![],
                    sequence: 0xffff_ffff,
                }],
                outputs: vec![TxOut {
                    value: 49 * params::COIN,
                    script_pubkey: crate::address::p2wpkh_script(&[5; 20]),
                }],
                witnesses: vec![],
                lock_time: 0,
            }
        };
        let hex = crate::mining::to_hex(&tx.serialize(true));
        crate::mining::dispatch_rpc("sendrawtransaction", &serde_json::json!([hex]), &a.node)
            .unwrap();
        a.proto.on_local_block(&a.node); // personne n'est connecté
        let inv = NetMsg::Inv(vec![Inv {
            kind: InvKind::Tx,
            hash: tx.txid(),
        }]);
        a.proto
            .on_connected(&a.node, 1, addr("203.0.113.5:5000"), true, t);
        a.proto.on_message(&a.node, 1, version(1), t);
        let acts = a.proto.on_message(&a.node, 1, NetMsg::Verack, t);
        assert!(sends(&acts, 1).contains(&inv), "{acts:?}");
        let again = |acts: &[Action]| {
            acts.iter()
                .any(|x| matches!(x, Action::Broadcast { msg, .. } if *msg == inv))
        };
        // Réannoncée de temps en temps, jusqu'à sa confirmation.
        assert!(!again(
            &a.proto.on_tick(&a.node, t + Duration::from_secs(60))
        ));
        assert!(again(
            &a.proto.on_tick(&a.node, t + Duration::from_secs(660))
        ));
        {
            let mut n = a.node.lock().unwrap();
            let tip = n.utxo.tip();
            let b = block_on(&n, &tip, vec![tx], 1);
            chainstate::add_block(&mut n, b).unwrap();
        }
        assert!(!again(
            &a.proto.on_tick(&a.node, t + Duration::from_secs(1_300))
        ));
    }

    #[test]
    fn private_addresses_from_a_public_peer_are_ignored() {
        let mut a = side("privaddr", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        handshake(&mut a, 2, "192.168.1.9:5000", t);
        let list: Vec<SocketAddr> = [
            "192.168.1.1:80",
            "10.0.0.3:9100",
            "127.0.0.1:39737",
            "169.254.1.1:80",
            "[fe80::1]:80",
            "[fd00::1]:80",
            "[::1]:80",
            "198.51.100.4:39735",
        ]
        .map(addr)
        .to_vec();
        a.proto
            .on_message(&a.node, 1, NetMsg::Addr(list.clone()), t);
        assert_eq!(
            a.proto.book.candidates(100),
            vec![addr("198.51.100.4:39735")]
        );
        a.proto.on_message(&a.node, 2, NetMsg::Addr(list), t);
        let mut got = a.proto.book.candidates(100);
        got.sort();
        assert_eq!(
            got,
            vec![addr("192.168.1.1:80"), addr("198.51.100.4:39735")]
        );
    }

    #[test]
    fn slow_peer_still_sending_is_kept() {
        let mut a = side("slow", 0);
        let mut b = side("slow-b", 10);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let blocks: Vec<Block> = {
            let mut n = b.node.lock().unwrap();
            (1..=10)
                .map(|h| Block::parse(&n.blocks.get(h).unwrap().unwrap()).unwrap())
                .collect()
        };
        b.proto.peers.clear();
        let hs = blocks.iter().map(|b| b.header).collect();
        a.proto.on_message(&a.node, 1, NetMsg::Headers(hs), t);
        assert_eq!(a.proto.peer(1).unwrap().in_flight.len(), 10);
        // Un bloc toutes les 40 s : lent, mais il avance.
        for (i, blk) in blocks.iter().take(5).enumerate() {
            let now = t + Duration::from_secs(40 * (i as u64 + 1));
            a.proto
                .on_message(&a.node, 1, NetMsg::Block(blk.clone()), now);
            let acts = a.proto.on_tick(&a.node, now + Duration::from_secs(1));
            assert!(!acts.contains(&Action::Disconnect(1)), "bloc {i}");
        }
        // Plus rien pendant plus d'une minute : coupé.
        let acts = a.proto.on_tick(&a.node, t + Duration::from_secs(262));
        assert!(acts.contains(&Action::Disconnect(1)));
    }

    #[test]
    fn withheld_block_is_asked_to_a_peer_that_has_it() {
        let mut a = side("drip", 0);
        let mut b = side("drip-b", 16);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let blocks: Vec<Block> = {
            let mut n = b.node.lock().unwrap();
            (1..=16)
                .map(|h| Block::parse(&n.blocks.get(h).unwrap().unwrap()).unwrap())
                .collect()
        };
        b.proto.peers.clear();
        let hs: Vec<_> = blocks.iter().map(|b| b.header).collect();
        a.proto
            .on_message(&a.node, 1, NetMsg::Headers(hs.clone()), t);
        handshake(&mut a, 2, "198.51.100.5:5000", t);
        let want = NetMsg::GetData(vec![Inv {
            kind: InvKind::Block,
            hash: blocks[0].header.hash(),
        }]);
        // Il garde le premier bloc et envoie les autres un à un, juste avant le délai. L'autre
        // pair n'a d'abord rien annoncé : personne n'est coupé pour autant.
        let mut asked_at = None;
        for (i, blk) in blocks.iter().skip(1).take(9).enumerate() {
            let now = t + Duration::from_secs(50 * (i as u64 + 1));
            a.proto
                .on_message(&a.node, 1, NetMsg::Block(blk.clone()), now);
            a.proto.on_message(&a.node, 2, NetMsg::Ping(1), now);
            if i == 8 {
                a.proto
                    .on_message(&a.node, 2, NetMsg::Headers(hs.clone()), now);
            }
            let acts = a.proto.on_tick(&a.node, now);
            assert!(!acts.iter().any(|x| matches!(x, Action::Disconnect(_))));
            if sends(&acts, 2).contains(&want) {
                asked_at = asked_at.or(Some(i));
            }
        }
        assert_eq!(asked_at, Some(8));
    }

    #[test]
    fn silent_peers_prove_nothing_about_the_network() {
        let mut a = side("deadlink", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let x = addr("198.51.100.7:39735");
        a.proto.book.add(x);
        // Coupure : la connexion a l'air ouverte mais plus rien n'arrive.
        for i in 0..20 {
            a.proto
                .on_connect_failed(x, t + Duration::from_secs(200 + i));
        }
        assert_eq!(a.proto.book.candidates(10), vec![x]);
        for _ in 0..crate::addrbook::MAX_FAILURES {
            a.proto.on_connect_failed(x, t);
        }
        assert!(a.proto.book.candidates(10).is_empty());
    }

    #[test]
    fn only_a_peer_we_called_ends_the_wait() {
        let mut a = side("waitin", 0);
        let t = Instant::now();
        a.node.lock().unwrap().peer_wait = Some(None);
        for (id, inbound) in [(1, true), (2, false)] {
            a.proto.on_connected(
                &a.node,
                id,
                addr(&format!("203.0.113.{id}:5000")),
                inbound,
                t,
            );
            a.proto.on_message(&a.node, id, version(id), t);
            a.proto.on_message(&a.node, id, NetMsg::Verack, t);
            a.proto.on_message(&a.node, id, NetMsg::Headers(vec![]), t);
            assert_eq!(a.node.lock().unwrap().waiting_for_peers(), inbound);
        }
    }

    #[test]
    fn strangers_alone_do_not_make_blocks_final() {
        // (adresse, entrant) des pairs présents, `--peer`, bien relié ou non.
        let cases: [(&[(&str, bool)], &str, bool); 11] = [
            (&[("203.0.113.1:5000", true)], "203.0.113.1", false),
            (&[("100.64.0.9:5000", true)], "", false),
            (&[], "", false),
            (
                &[("203.0.113.1:5000", true), ("8.8.8.8:5000", true)],
                "",
                false,
            ),
            (&[("203.0.113.1:5000", false)], "", false),
            (
                &[("203.0.113.1:5000", false), ("203.0.9.1:5000", false)],
                "",
                false,
            ),
            (
                &[("203.0.113.1:5000", false), ("8.8.8.8:5000", true)],
                "",
                false,
            ),
            (
                &[("203.0.113.1:5000", false), ("8.8.8.8:5000", false)],
                "",
                true,
            ),
            (&[("203.0.113.1:5000", false)], "203.0.113.1", true),
            (&[("[::ffff:203.0.113.1]:5000", false)], "203.0.113.1", true),
            (&[("192.168.1.9:5000", true)], "", true),
        ];
        for (i, (peers, trusted, want)) in cases.into_iter().enumerate() {
            let mut a = side(&format!("linked{i}"), 3);
            a.proto.trusted = trusted.parse().into_iter().collect();
            let t = Instant::now();
            for (id, (at, inbound)) in peers.iter().enumerate() {
                let id = id as PeerId;
                a.proto.on_connected(&a.node, id, addr(at), *inbound, t);
                let early = a.proto.well_connected(&a.node.lock().unwrap());
                assert!(!early || id > 0, "pas avant la présentation");
                a.proto.on_message(&a.node, id, version(id + 1), t);
                a.proto.on_message(&a.node, id, NetMsg::Verack, t);
            }
            let n = a.node.lock().unwrap();
            assert_eq!(a.proto.well_connected(&n), want, "cas {i}");
            // Tous sur une autre chaîne : ils ne confirment rien.
            for p in a.proto.peers.values_mut() {
                p.last_known = Some([7; 32]);
            }
            assert!(!a.proto.well_connected(&n), "cas {i}, autre chaîne");
            for p in a.proto.peers.values_mut() {
                p.last_known = Some(n.tree.active_tip());
            }
            assert_eq!(a.proto.well_connected(&n), want, "cas {i}, même chaîne");
        }
    }

    #[test]
    fn announces_do_not_single_out_local_txs() {
        let mut a = side("mixtx", 103);
        let t = Instant::now();
        let mk = |n: &mut LocalNode, h: u32| {
            let cb = Block::parse(&n.blocks.get(h).unwrap().unwrap()).unwrap();
            Transaction {
                version: 2,
                inputs: vec![TxIn {
                    prevout: OutPoint {
                        txid: cb.txs[0].txid(),
                        vout: 0,
                    },
                    script_sig: vec![],
                    sequence: 0xffff_ffff,
                }],
                outputs: vec![TxOut {
                    value: 49 * params::COIN,
                    script_pubkey: crate::address::p2wpkh_script(&[5; 20]),
                }],
                witnesses: vec![],
                lock_time: 0,
            }
        };
        let (mine, relayed) = {
            let mut n = a.node.lock().unwrap();
            n.solo = false;
            (mk(&mut n, 1), mk(&mut n, 2))
        };
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        a.proto
            .on_message(&a.node, 1, NetMsg::Tx(relayed.clone()), t);
        let hex = crate::mining::to_hex(&mine.serialize(true));
        crate::mining::dispatch_rpc("sendrawtransaction", &serde_json::json!([hex]), &a.node)
            .unwrap();
        let both = |acts: &[Action]| {
            acts.iter().any(|x| match x {
                Action::Send(_, NetMsg::Inv(v))
                | Action::Broadcast {
                    msg: NetMsg::Inv(v),
                    ..
                } => [&mine, &relayed]
                    .iter()
                    .all(|tx| v.iter().any(|i| i.hash == tx.txid())),
                _ => false,
            })
        };
        a.proto
            .on_connected(&a.node, 2, addr("198.51.100.5:5000"), true, t);
        a.proto.on_message(&a.node, 2, version(2), t);
        assert!(both(&a.proto.on_message(&a.node, 2, NetMsg::Verack, t)));
        assert!(both(
            &a.proto.on_tick(&a.node, t + Duration::from_secs(660))
        ));
    }

    #[test]
    fn invalid_signature_bans() {
        let mut a = side("badsig", 101);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let mut tx = {
            let n = &mut *a.node.lock().unwrap();
            let cb = Block::parse(&n.blocks.get(1).unwrap().unwrap()).unwrap();
            Transaction {
                version: 2,
                inputs: vec![TxIn {
                    prevout: OutPoint {
                        txid: cb.txs[0].txid(),
                        vout: 0,
                    },
                    script_sig: vec![],
                    sequence: 0xffff_ffff,
                }],
                outputs: vec![TxOut {
                    value: 49 * params::COIN,
                    script_pubkey: crate::address::p2wpkh_script(&[5; 20]),
                }],
                witnesses: vec![],
                lock_time: 0,
            }
        };
        // Fausse seulement pour nos règles de relais (7 écrit en deux octets) : un autre
        // logiciel pourrait l'envoyer de bonne foi. Seule la répétition est punie.
        tx.inputs[0].script_sig = vec![1, 7];
        let banned = |acts: &[Action]| acts.iter().any(|x| matches!(x, Action::Ban(1, _)));
        for _ in 0..MAX_ODD_TXS {
            let acts = a.proto.on_message(&a.node, 1, NetMsg::Tx(tx.clone()), t);
            assert!(!banned(&acts), "{acts:?}");
        }
        // Une par minute : toujours accepté.
        for i in 1..50 {
            let at = t + Duration::from_secs(60 * i);
            let acts = a.proto.on_message(&a.node, 1, NetMsg::Tx(tx.clone()), at);
            assert!(!banned(&acts), "{acts:?}");
        }
        let at = t + Duration::from_secs(60 * 49);
        // Se reconnecter n'efface rien.
        a.proto.on_disconnected(&a.node, 1);
        handshake(&mut a, 1, "203.0.113.5:6000", at);
        let acts = a.proto.on_message(&a.node, 1, NetMsg::Tx(tx.clone()), at);
        assert!(banned(&acts), "{acts:?}");

        // Par un relais, chaque visite a une autre adresse : le compte est commun.
        for i in 0..=MAX_ODD_TXS {
            a.proto.on_disconnected(&a.node, 1);
            handshake(&mut a, 1, &format!("240.0.1.{i}:6000"), at);
            let acts = a.proto.on_message(&a.node, 1, NetMsg::Tx(tx.clone()), at);
            assert_eq!(banned(&acts), i == MAX_ODD_TXS, "{i} {acts:?}");
        }

        // Fausse pour tout le monde : bannie dès la première.
        let mut a = side("badsig2", 101);
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        tx.inputs[0].script_sig = vec![];
        let paid = tx.txid();
        {
            let n = &mut *a.node.lock().unwrap();
            let tip = n.tree.best_tip();
            let b = block_on(n, &tip, vec![tx.clone()], 1);
            chainstate::add_block(n, b).unwrap();
        }
        tx.inputs[0].prevout = OutPoint {
            txid: paid,
            vout: 0,
        };
        tx.outputs[0].value -= params::COIN;
        tx.witnesses = vec![vec![vec![1; 71], vec![2; 33]]]; // mauvaise clé
        let acts = a.proto.on_message(&a.node, 1, NetMsg::Tx(tx), t);
        assert!(banned(&acts), "{acts:?}");
    }

    #[test]
    fn peers_cannot_push_side_branches_out_with_easy_headers() {
        // Nœud encore au genesis : ses enfants sont faciles à produire. Envoyés par un pair, en
        // en-têtes ou en blocs, ils ne chassent pas une branche de plus de travail.
        let mut a = side("easyhdr", 0);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let mut other = side("easyhdr-b", 0);
        let (good, best, easy) = {
            let mut n = a.node.lock().unwrap();
            n.tree.set_max_side(3);
            let mut m = other.node.lock().unwrap();
            let best = grow(&mut m, g(), 5, 1);
            let good = grow(&mut m, g(), 3, 2);
            for h in best.iter().chain(&good) {
                let header = *m.tree.get(h).unwrap();
                n.tree
                    .accept_header(header, crate::consensus::now())
                    .unwrap();
            }
            let easy: Vec<Block> = (10..16).map(|i| block_on(&n, &g(), vec![], i)).collect();
            (good, best, easy)
        };
        other.proto.peers.clear();
        for b in &easy[..3] {
            a.proto
                .on_message(&a.node, 1, NetMsg::Headers(vec![b.header]), t);
        }
        for b in &easy[3..] {
            a.proto.on_message(&a.node, 1, NetMsg::Block(b.clone()), t);
        }
        let n = a.node.lock().unwrap();
        assert!(n.tree.get(&good[2]).is_some() && n.tree.get(&best[4]).is_some());
    }

    #[test]
    fn unrequested_block_of_a_weaker_branch_is_not_kept() {
        let mut a = side("weakblock", 20);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let (old, tip) = {
            let n = a.node.lock().unwrap();
            (
                n.tree.active_hash_at(10).unwrap(),
                n.tree.active_hash_at(19).unwrap(),
            )
        };
        let (weak, rival) = {
            let n = a.node.lock().unwrap();
            (block_on(&n, &old, vec![], 7), block_on(&n, &tip, vec![], 7))
        };
        a.proto
            .on_message(&a.node, 1, NetMsg::Block(weak.clone()), t);
        a.proto
            .on_message(&a.node, 1, NetMsg::Block(rival.clone()), t);
        let n = a.node.lock().unwrap();
        assert!(
            !n.side_blocks.contains(&weak.header.hash()),
            "jamais demandé, trop faible"
        );
        assert!(
            n.side_blocks.contains(&rival.header.hash()),
            "aussi fort que la pointe"
        );
    }

    #[test]
    fn too_new_header_is_asked_again() {
        use crate::chainstate::testutil::block_after;
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(5)));
        let mut a = side("r2toonew", 0);
        let t = Instant::now();
        let b = {
            let mut n = a.node.lock().unwrap();
            let gt = n.tree.get(&g()).unwrap().time;
            let b0 = block_after(&n, &g(), vec![], 1, crate::consensus::now() - 3000 - gt);
            let mut tip = b0.header.hash();
            chainstate::add_block(&mut n, b0).unwrap();
            for _ in 0..9 {
                let b = block_after(&n, &tip, vec![], 1, 300);
                tip = b.header.hash();
                chainstate::add_block(&mut n, b).unwrap();
            }
            let pt = n.tree.get(&tip).unwrap().time;
            block_after(&n, &tip, vec![], 2, crate::consensus::now() + 121 - pt)
        };
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        a.proto
            .on_message(&a.node, 1, NetMsg::Headers(vec![b.header]), t);
        std::thread::sleep(Duration::from_millis(1500));
        assert!(
            b.header.time <= crate::consensus::now() + 120,
            "valable maintenant"
        );
        let mut asked = false;
        for s in 0..600u64 {
            for x in a.proto.on_tick(&a.node, t + Duration::from_secs(4 + s)) {
                asked |= matches!(
                    x,
                    Action::Send(_, NetMsg::GetHeaders { .. })
                        | Action::Send(_, NetMsg::GetData(_))
                );
            }
        }
        assert!(asked, "bloc devenu valable, jamais redemandé");
    }

    #[test]
    fn corrupt_copy_does_not_drop_the_requested_block() {
        let mut a = side("r2corrupt", 20);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        handshake(&mut a, 2, "198.51.100.5:5000", t);
        // Branche rivale depuis le bloc 10, plus longue, construite dans un autre nœud.
        let o = side("r2corrupt2", 0);
        let blocks: Vec<Block> = {
            let old: Vec<Block> = {
                let mut n = a.node.lock().unwrap();
                (1..=10)
                    .map(|h| Block::parse(&n.blocks.get(h).unwrap().unwrap()).unwrap())
                    .collect()
            };
            let mut n = o.node.lock().unwrap();
            for b in old {
                chainstate::add_block(&mut n, b).unwrap();
            }
            let mut tip = n.tree.active_tip();
            (0..15)
                .map(|_| {
                    let b = block_on(&n, &tip, vec![], 9);
                    tip = b.header.hash();
                    chainstate::add_block(&mut n, b.clone()).unwrap();
                    b
                })
                .collect()
        };
        let acts = a.proto.on_message(
            &a.node,
            1,
            NetMsg::Headers(blocks.iter().map(|b| b.header).collect()),
            t,
        );
        assert!(acts
            .iter()
            .any(|x| matches!(x, Action::Send(1, NetMsg::GetData(_)))));
        let mut bad = blocks[0].clone();
        bad.txs[0].outputs[0].value -= 1;
        a.proto.on_message(&a.node, 2, NetMsg::Block(bad), t);
        a.proto
            .on_message(&a.node, 1, NetMsg::Block(blocks[0].clone()), t);
        let kept = a
            .node
            .lock()
            .unwrap()
            .side_blocks
            .contains(&blocks[0].header.hash());
        assert!(kept, "bloc demandé, puis jeté");
    }

    #[test]
    fn peer_moved_to_a_lighter_chain_is_asked_for_its_blocks() {
        let mut a = side("lighter", 0);
        let t = Instant::now();
        let mk = |tag: u8, c: usize| -> Vec<Block> {
            let o = side(&format!("lighter{tag}"), 0);
            let mut n = o.node.lock().unwrap();
            let mut tip = g();
            (0..c)
                .map(|_| {
                    let b = block_on(&n, &tip, vec![], tag);
                    tip = b.header.hash();
                    chainstate::add_block(&mut n, b.clone()).unwrap();
                    b
                })
                .collect()
        };
        let (heavy, light) = (mk(9, 8), mk(1, 5));
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        a.proto.on_message(
            &a.node,
            1,
            NetMsg::Headers(heavy.iter().map(|b| b.header).collect()),
            t,
        );
        for b in &heavy {
            a.proto.on_message(&a.node, 1, NetMsg::Block(b.clone()), t);
        }
        assert_eq!(
            a.node.lock().unwrap().tree.active_tip(),
            heavy[7].header.hash()
        );
        // Son opérateur le fait passer sur la chaîne légère : il l'annonce.
        a.proto.on_message(
            &a.node,
            1,
            NetMsg::Headers(light.iter().map(|b| b.header).collect()),
            t,
        );
        {
            let mut n = a.node.lock().unwrap();
            assert!(n.tree.choose(&light[4].header.hash()));
        }
        let mut asked = false;
        for s in 1..5u64 {
            let now = t + Duration::from_secs(s);
            let acts = a.proto.on_tick(&a.node, now);
            asked |= acts
                .iter()
                .any(|x| matches!(x, Action::Send(1, NetMsg::GetData(_))));
            a.proto.on_message(
                &a.node,
                1,
                NetMsg::Headers(light.iter().map(|b| b.header).collect()),
                now,
            );
        }
        assert!(asked, "blocs de la chaîne choisie jamais demandés");
    }

    #[test]
    fn unrequested_block_of_a_refused_branch_is_dropped() {
        let mut a = side("refused-block", 5);
        let t = Instant::now();
        handshake(&mut a, 1, "203.0.113.5:5000", t);
        let blocks: Vec<Block> = {
            let mut n = a.node.lock().unwrap();
            let ours = n.tree.active_tip();
            n.tree.raise_final(&ours);
            let mut tip = g();
            (0..8)
                .map(|_| {
                    let b = block_on(&n, &tip, vec![], 9);
                    tip = b.header.hash();
                    let now = crate::consensus::now();
                    n.tree.accept_header(b.header, now).unwrap();
                    b
                })
                .collect()
        };
        a.proto
            .on_message(&a.node, 1, NetMsg::Block(blocks[7].clone()), t);
        assert!(a.node.lock().unwrap().side_blocks.is_empty());
        assert!(!a.proto.peers[&1].closing, "pair honnête gardé");
    }
}
