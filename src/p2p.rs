//! Messages du protocole entre nœuds BDLXS, bornés : décodage strict, limites de taille.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::block::Block;
use crate::header::{BlockHeader, Hash256};
use crate::message::{put_varint, read_message, write_message, Reader};
use crate::params;
use crate::tx::Transaction;

pub use crate::message::MAX_PAYLOAD as MAX_MESSAGE;
pub const MAX_HEADERS: usize = 2_000;
pub const MAX_INV: usize = 50_000;
pub const MAX_ADDR: usize = 1_000;
/// Taille maximale d'un locator (comme Bitcoin Core).
pub const MAX_LOCATOR: usize = 101;
pub const PROTOCOL_VERSION: i32 = 70016;
pub const USER_AGENT: &str = concat!("/BDLXS:", env!("CARGO_PKG_VERSION"), "/");
/// NODE_NETWORK | NODE_WITNESS : blocs complets, avec témoins.
pub const SERVICES: u64 = 1 | 8;
const MAX_USER_AGENT: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionMsg {
    pub version: i32,
    pub services: u64,
    pub timestamp: i64,
    /// Adresse d'écoute annoncée par l'émetteur (`None` : port 0, il n'écoute pas). L'IP peut
    /// être 0.0.0.0 (écoute sur toutes les interfaces) : seul le port est fiable.
    pub addr_from: Option<SocketAddr>,
    pub nonce: u64,
    pub user_agent: String,
    pub start_height: i32,
    pub relay: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InvKind {
    Tx,
    Block,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Inv {
    pub kind: InvKind,
    pub hash: Hash256,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetMsg {
    Version(VersionMsg),
    Verack,
    Ping(u64),
    Pong(u64),
    GetHeaders {
        locator: Vec<Hash256>,
        stop: Hash256,
    },
    Headers(Vec<BlockHeader>),
    GetData(Vec<Inv>),
    Block(Block),
    Inv(Vec<Inv>),
    Tx(Transaction),
    NotFound(Vec<Inv>),
    GetAddr,
    Addr(Vec<SocketAddr>),
    SendHeaders,
    Unknown(String),
}

/// Message illisible ou hors limites : toujours un motif de bannissement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed(pub &'static str);

impl From<io::Error> for Malformed {
    fn from(_: io::Error) -> Malformed {
        Malformed("payload illisible")
    }
}

fn put_net_addr(buf: &mut Vec<u8>, services: u64, addr: Option<&SocketAddr>) {
    buf.extend_from_slice(&services.to_le_bytes());
    let (ip, port) = match addr {
        Some(a) => (
            match a.ip() {
                IpAddr::V4(v4) => v4.to_ipv6_mapped(),
                IpAddr::V6(v6) => v6,
            },
            a.port(),
        ),
        None => (Ipv4Addr::UNSPECIFIED.to_ipv6_mapped(), 0),
    };
    buf.extend_from_slice(&ip.octets());
    buf.extend_from_slice(&port.to_be_bytes());
}

/// Lit une adresse réseau (services, IP, port) telle quelle.
fn read_raw_addr(r: &mut Reader) -> Result<SocketAddr, Malformed> {
    r.u64()?;
    let ip: [u8; 16] = r.take(16)?.try_into().unwrap();
    let port = u16::from_be_bytes(r.take(2)?.try_into().unwrap());
    let ip6 = Ipv6Addr::from(ip);
    let ip = match ip6.to_ipv4_mapped() {
        Some(v4) => IpAddr::V4(v4),
        None => IpAddr::V6(ip6),
    };
    Ok(SocketAddr::new(ip, port))
}

/// Lit une adresse à laquelle se connecter ; `None` si l'IP ou le port n'est pas précisé.
fn read_net_addr(r: &mut Reader) -> Result<Option<SocketAddr>, Malformed> {
    let a = read_raw_addr(r)?;
    Ok((a.port() != 0 && !a.ip().is_unspecified()).then_some(a))
}

fn read_count(r: &mut Reader, max: usize, what: &'static str) -> Result<usize, Malformed> {
    let n = r.compact_size()? as usize;
    if n > max {
        return Err(Malformed(what));
    }
    Ok(n)
}

fn read_hash(r: &mut Reader) -> Result<Hash256, Malformed> {
    Ok(r.take(32)?.try_into().unwrap())
}

fn put_invs(p: &mut Vec<u8>, invs: &[Inv]) {
    put_varint(p, invs.len() as u64);
    for i in invs {
        let t: u32 = match i.kind {
            InvKind::Tx => 1,
            InvKind::Block => 2,
        };
        p.extend_from_slice(&t.to_le_bytes());
        p.extend_from_slice(&i.hash);
    }
}

/// Inventaire : types témoins lus comme leur type de base, types inconnus ignorés.
fn read_invs(r: &mut Reader) -> Result<Vec<Inv>, Malformed> {
    let n = read_count(r, MAX_INV, "trop d'entrées d'inventaire")?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let t = r.u32()?;
        let hash = read_hash(r)?;
        let kind = match t & !0x4000_0000 {
            1 => InvKind::Tx,
            2 => InvKind::Block,
            _ => continue,
        };
        out.push(Inv { kind, hash });
    }
    Ok(out)
}

impl NetMsg {
    pub fn command(&self) -> &'static str {
        match self {
            NetMsg::Version(_) => "version",
            NetMsg::Verack => "verack",
            NetMsg::Ping(_) => "ping",
            NetMsg::Pong(_) => "pong",
            NetMsg::GetHeaders { .. } => "getheaders",
            NetMsg::Headers(_) => "headers",
            NetMsg::GetData(_) => "getdata",
            NetMsg::Block(_) => "block",
            NetMsg::Inv(_) => "inv",
            NetMsg::Tx(_) => "tx",
            NetMsg::NotFound(_) => "notfound",
            NetMsg::GetAddr => "getaddr",
            NetMsg::Addr(_) => "addr",
            NetMsg::SendHeaders => "sendheaders",
            NetMsg::Unknown(_) => "unknown",
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut p = Vec::new();
        match self {
            NetMsg::Version(v) => {
                p.extend_from_slice(&v.version.to_le_bytes());
                p.extend_from_slice(&v.services.to_le_bytes());
                p.extend_from_slice(&v.timestamp.to_le_bytes());
                put_net_addr(&mut p, 0, None); // addr_recv
                put_net_addr(&mut p, v.services, v.addr_from.as_ref());
                p.extend_from_slice(&v.nonce.to_le_bytes());
                put_varint(&mut p, v.user_agent.len() as u64);
                p.extend_from_slice(v.user_agent.as_bytes());
                p.extend_from_slice(&v.start_height.to_le_bytes());
                p.push(v.relay as u8);
            }
            NetMsg::Verack | NetMsg::GetAddr | NetMsg::SendHeaders | NetMsg::Unknown(_) => {}
            NetMsg::Ping(n) | NetMsg::Pong(n) => p.extend_from_slice(&n.to_le_bytes()),
            NetMsg::GetHeaders { locator, stop } => {
                p.extend_from_slice(&(PROTOCOL_VERSION as u32).to_le_bytes());
                put_varint(&mut p, locator.len() as u64);
                for h in locator {
                    p.extend_from_slice(h);
                }
                p.extend_from_slice(stop);
            }
            NetMsg::Headers(hs) => {
                put_varint(&mut p, hs.len() as u64);
                for h in hs {
                    p.extend_from_slice(&h.serialize());
                    p.push(0);
                }
            }
            NetMsg::GetData(i) | NetMsg::Inv(i) | NetMsg::NotFound(i) => put_invs(&mut p, i),
            NetMsg::Block(b) => p = b.serialize(true),
            NetMsg::Tx(t) => p = t.serialize(true),
            NetMsg::Addr(addrs) => {
                put_varint(&mut p, addrs.len() as u64);
                let now = crate::consensus::now();
                for a in addrs {
                    p.extend_from_slice(&now.to_le_bytes());
                    put_net_addr(&mut p, SERVICES, Some(a));
                }
            }
        }
        p
    }

    pub fn decode(command: &str, payload: &[u8]) -> Result<NetMsg, Malformed> {
        let mut r = Reader::new(payload);
        let msg = match command {
            "version" => {
                let version = r.i32()?;
                let services = r.u64()?;
                let timestamp = r.i64()?;
                read_net_addr(&mut r)?; // addr_recv
                let addr_from = Some(read_raw_addr(&mut r)?).filter(|a| a.port() != 0);
                let nonce = r.u64()?;
                let ua_len = read_count(&mut r, MAX_USER_AGENT, "user agent trop long")?;
                let user_agent = String::from_utf8_lossy(r.take(ua_len)?).into_owned();
                let start_height = r.i32()?;
                let relay = if r.remaining() > 0 {
                    r.u8()? != 0
                } else {
                    true
                };
                NetMsg::Version(VersionMsg {
                    version,
                    services,
                    timestamp,
                    addr_from,
                    nonce,
                    user_agent,
                    start_height,
                    relay,
                })
            }
            "verack" => NetMsg::Verack,
            "getaddr" => NetMsg::GetAddr,
            "sendheaders" => NetMsg::SendHeaders,
            "ping" => NetMsg::Ping(r.u64()?),
            "pong" => NetMsg::Pong(r.u64()?),
            "getheaders" => {
                r.u32()?; // version
                let n = read_count(&mut r, MAX_LOCATOR, "locator trop long")?;
                let mut locator = Vec::with_capacity(n);
                for _ in 0..n {
                    locator.push(read_hash(&mut r)?);
                }
                NetMsg::GetHeaders {
                    locator,
                    stop: read_hash(&mut r)?,
                }
            }
            "headers" => {
                let n = read_count(&mut r, MAX_HEADERS, "trop d'en-têtes")?;
                let mut hs = Vec::with_capacity(n);
                for _ in 0..n {
                    let raw: [u8; 80] = r.take(80)?.try_into().unwrap();
                    if r.compact_size()? != 0 {
                        return Err(Malformed("en-tête avec transactions"));
                    }
                    hs.push(BlockHeader::deserialize(&raw));
                }
                NetMsg::Headers(hs)
            }
            "getdata" => NetMsg::GetData(read_invs(&mut r)?),
            "inv" => NetMsg::Inv(read_invs(&mut r)?),
            "notfound" => NetMsg::NotFound(read_invs(&mut r)?),
            "block" => {
                return Block::parse(payload)
                    .map(NetMsg::Block)
                    .map_err(|_| Malformed("bloc illisible"))
            }
            "tx" => {
                return Transaction::from_bytes(payload)
                    .map(NetMsg::Tx)
                    .map_err(|_| Malformed("transaction illisible"))
            }
            "addr" => {
                let n = read_count(&mut r, MAX_ADDR, "trop d'adresses")?;
                let mut addrs = Vec::with_capacity(n);
                for _ in 0..n {
                    r.u32()?; // horodatage
                    if let Some(a) = read_net_addr(&mut r)? {
                        addrs.push(a);
                    }
                }
                NetMsg::Addr(addrs)
            }
            other => return Ok(NetMsg::Unknown(other.to_string())),
        };
        if r.remaining() != 0 {
            return Err(Malformed("octets en trop"));
        }
        Ok(msg)
    }
}

/// Écrit `msg` encadré (magic du réseau courant).
pub fn write_net<W: Write>(w: &mut W, msg: &NetMsg) -> io::Result<()> {
    write_message(w, params::chain().magic, msg.command(), &msg.encode())
}

/// Lit un message encadré : erreur d'E/S ou de cadre (`Err`), contenu illisible (`Ok(Err)`).
pub fn read_net<R: Read>(r: &mut R) -> io::Result<Result<NetMsg, Malformed>> {
    let (command, payload) = read_message(r, params::chain().magic)?;
    Ok(NetMsg::decode(&command, &payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::Block;
    use crate::header::BlockHeader;
    use crate::message::{read_message, write_message};
    use crate::tx::{OutPoint, Transaction, TxIn, TxOut};
    use std::net::SocketAddr;

    fn tx(witness: bool) -> Transaction {
        Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: [3; 32],
                    vout: 1,
                },
                script_sig: vec![],
                sequence: 0xffff_fffe,
            }],
            outputs: vec![TxOut {
                value: 1_000,
                script_pubkey: vec![
                    0x00, 0x14, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
                ],
            }],
            witnesses: if witness {
                vec![vec![vec![1; 72], vec![2; 33]]]
            } else {
                vec![]
            },
            lock_time: 5,
        }
    }

    fn samples() -> Vec<NetMsg> {
        let h = BlockHeader::genesis();
        let addr: SocketAddr = "203.0.113.5:39735".parse().unwrap();
        let addr6: SocketAddr = "[2001:db8::1]:39735".parse().unwrap();
        vec![
            NetMsg::Version(VersionMsg {
                version: PROTOCOL_VERSION,
                services: SERVICES,
                timestamp: 1_800_000_000,
                addr_from: Some(addr),
                nonce: 42,
                user_agent: USER_AGENT.to_string(),
                start_height: 17,
                relay: true,
            }),
            NetMsg::Version(VersionMsg {
                version: PROTOCOL_VERSION,
                services: 0,
                timestamp: 1,
                addr_from: None,
                nonce: 0,
                user_agent: String::new(),
                start_height: 0,
                relay: false,
            }),
            NetMsg::Verack,
            NetMsg::Ping(7),
            NetMsg::Pong(7),
            NetMsg::GetHeaders {
                locator: vec![[1; 32], [2; 32]],
                stop: [0; 32],
            },
            NetMsg::Headers(vec![h, h]),
            NetMsg::GetData(vec![
                Inv {
                    kind: InvKind::Block,
                    hash: [4; 32],
                },
                Inv {
                    kind: InvKind::Tx,
                    hash: [5; 32],
                },
            ]),
            NetMsg::Block(Block {
                header: h,
                txs: vec![tx(false), tx(true)],
            }),
            NetMsg::Inv(vec![Inv {
                kind: InvKind::Tx,
                hash: [6; 32],
            }]),
            NetMsg::Tx(tx(true)),
            NetMsg::NotFound(vec![Inv {
                kind: InvKind::Block,
                hash: [8; 32],
            }]),
            NetMsg::GetAddr,
            NetMsg::Addr(vec![addr, addr6]),
            NetMsg::SendHeaders,
        ]
    }

    #[test]
    fn roundtrip_every_message() {
        for m in samples() {
            let payload = m.encode();
            assert_eq!(
                NetMsg::decode(m.command(), &payload),
                Ok(m.clone()),
                "{}",
                m.command()
            );
        }
    }

    #[test]
    fn witness_inv_types_read_as_base_type() {
        let mut p = vec![1u8];
        p.extend_from_slice(&0x4000_0002u32.to_le_bytes());
        p.extend_from_slice(&[9; 32]);
        assert_eq!(
            NetMsg::decode("getdata", &p),
            Ok(NetMsg::GetData(vec![Inv {
                kind: InvKind::Block,
                hash: [9; 32]
            }]))
        );
    }

    fn counted(n: u64, item: &[u8]) -> Vec<u8> {
        let mut p = Vec::new();
        crate::message::put_varint(&mut p, n);
        for _ in 0..n {
            p.extend_from_slice(item);
        }
        p
    }

    #[test]
    fn limits_are_malformed() {
        let mut hdr = BlockHeader::genesis().serialize().to_vec();
        hdr.push(0);
        assert!(NetMsg::decode("headers", &counted(2_000, &hdr)).is_ok());
        assert!(NetMsg::decode("headers", &counted(2_001, &hdr)).is_err());
        let mut inv = 2u32.to_le_bytes().to_vec();
        inv.extend_from_slice(&[1; 32]);
        assert!(NetMsg::decode("inv", &counted(50_000, &inv)).is_ok());
        assert!(NetMsg::decode("inv", &counted(50_001, &inv)).is_err());
        assert!(NetMsg::decode("getdata", &counted(50_001, &inv)).is_err());
        let addr = NetMsg::Addr(vec!["203.0.113.5:1".parse().unwrap()]).encode();
        let one = &addr[1..];
        assert!(NetMsg::decode("addr", &counted(1_000, one)).is_ok());
        assert!(NetMsg::decode("addr", &counted(1_001, one)).is_err());
        // Un en-tête de la liste `headers` doit annoncer 0 transaction.
        let mut bad = BlockHeader::genesis().serialize().to_vec();
        bad.push(1);
        assert!(NetMsg::decode("headers", &counted(1, &bad)).is_err());
        // Un locator de plus de 101 hashes est refusé.
        let mut gh = PROTOCOL_VERSION.to_le_bytes().to_vec();
        gh.extend(counted(102, &[1; 32]));
        gh.extend_from_slice(&[0; 32]);
        assert!(NetMsg::decode("getheaders", &gh).is_err());
    }

    #[test]
    fn truncated_and_trailing_bytes_are_malformed() {
        for m in samples() {
            let p = m.encode();
            if !p.is_empty() && m.command() != "version" {
                assert!(
                    NetMsg::decode(m.command(), &p[..p.len() - 1]).is_err(),
                    "{}",
                    m.command()
                );
            }
            let mut longer = p.clone();
            longer.push(0);
            // Version : un octet `relay` en plus est toléré seulement s'il manquait.
            assert!(
                NetMsg::decode(m.command(), &longer).is_err(),
                "{}",
                m.command()
            );
        }
    }

    #[test]
    fn version_without_relay_byte_accepted() {
        let NetMsg::Version(v) = &samples()[0] else {
            unreachable!()
        };
        let p = NetMsg::Version(v.clone()).encode();
        let got = NetMsg::decode("version", &p[..p.len() - 1]).unwrap();
        assert_eq!(
            got,
            NetMsg::Version(VersionMsg {
                relay: true,
                ..v.clone()
            })
        );
    }

    #[test]
    fn oversized_frame_refused_before_allocation() {
        let mut frame = Vec::new();
        write_message(&mut frame, crate::params::chain().magic, "block", &[]).unwrap();
        frame[16..20].copy_from_slice(&(MAX_MESSAGE as u32 + 1).to_le_bytes());
        let err = read_message(&mut &frame[..], crate::params::chain().magic).unwrap_err();
        assert!(err.to_string().contains("trop gros"), "{err}");
    }

    #[test]
    fn unknown_command_is_not_malformed() {
        assert_eq!(
            NetMsg::decode("feefilter", &[1, 2, 3]),
            Ok(NetMsg::Unknown("feefilter".into()))
        );
    }

    #[test]
    fn framed_roundtrip() {
        let mut buf = Vec::new();
        write_net(&mut buf, &NetMsg::Ping(99)).unwrap();
        assert_eq!(read_net(&mut &buf[..]).unwrap(), Ok(NetMsg::Ping(99)));
    }
}
