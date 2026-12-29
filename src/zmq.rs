//! Notifications hashblock de Bitcoin Core sur ZMTP 3.0, mécanisme NULL.

use crate::header::Hash256;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const HWM: usize = 1_000;
const MAX_CLIENTS: usize = 32;
const MAX_FRAME: u64 = 4096;
const MAX_SUBSCRIPTIONS: usize = 64;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const TOPIC: &[u8] = b"hashblock";
const GREETING: [u8; 64] = {
    let mut bytes = [0; 64];
    bytes[0] = 0xff;
    bytes[9] = 0x7f;
    bytes[10] = 3;
    bytes[12] = b'N';
    bytes[13] = b'U';
    bytes[14] = b'L';
    bytes[15] = b'L';
    bytes
};
const READY: &[u8] = b"\x04\x19\x05READY\x0bSocket-Type\0\0\0\x03PUB";
const MORE: u8 = 1;
const LONG: u8 = 2;
const COMMAND: u8 = 4;
const INVALID: io::ErrorKind = io::ErrorKind::InvalidData;

type Notification = [u8; 51];

enum Packet {
    Block(Notification),
    Pong(Vec<u8>),
}

#[derive(Default)]
struct Client {
    busy: AtomicBool,
    subscribed: AtomicBool,
    queue: Mutex<Option<SyncSender<Packet>>>,
}

#[derive(Default)]
struct Clients {
    stopped: AtomicBool,
    slots: [Client; MAX_CLIENTS],
}

pub struct Publisher {
    addr: SocketAddr,
    clients: Arc<Clients>,
    sequence: AtomicU32,
}

impl Publisher {
    pub fn start(addr: SocketAddr) -> io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let clients = Arc::new(Clients::default());
        let background = Arc::clone(&clients);
        std::thread::Builder::new().spawn(move || accept(listener, background))?;
        Ok(Self {
            addr,
            clients,
            sequence: AtomicU32::new(0),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Appelé sous le verrou du nœud : ni attente d'un verrou ni accès aux sockets.
    pub fn publish(&self, hash: &Hash256) {
        let seq = self.sequence.fetch_add(1, Ordering::Relaxed);
        let bytes = notification(hash, seq);
        for client in &self.clients.slots {
            if !client.subscribed.load(Ordering::Acquire) {
                continue;
            }
            let Ok(queue) = client.queue.try_lock() else {
                continue;
            };
            // La place a pu être réattribuée à un client encore sans abonnement.
            if let Some(tx) = queue
                .as_ref()
                .filter(|_| client.subscribed.load(Ordering::Acquire))
            {
                let _ = tx.try_send(Packet::Block(bytes));
            }
        }
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.clients.stopped.store(true, Ordering::Relaxed);
    }
}

fn notification(hash: &Hash256, seq: u32) -> Notification {
    let mut bytes = [0; 51];
    bytes[..13].copy_from_slice(b"\x01\x09hashblock\x01\x20");
    for (out, byte) in bytes[13..45].iter_mut().zip(hash.iter().rev()) {
        *out = *byte;
    }
    bytes[46] = 4;
    bytes[47..].copy_from_slice(&seq.to_le_bytes());
    bytes
}

fn accept(listener: TcpListener, clients: Arc<Clients>) {
    while !clients.stopped.load(Ordering::Relaxed) {
        let Ok((stream, _)) = listener.accept() else {
            // Pas de boucle serrée, y compris si le système manque de descripteurs.
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        let Some(slot) = clients
            .slots
            .iter()
            .position(|c| !c.busy.load(Ordering::Acquire))
        else {
            continue;
        };
        clients.slots[slot].busy.store(true, Ordering::Relaxed);
        let active = Arc::clone(&clients);
        if std::thread::Builder::new()
            .spawn(move || {
                let _ = serve(stream, &active, slot, deadline);
                active.slots[slot].busy.store(false, Ordering::Release);
            })
            .is_err()
        {
            clients.slots[slot].busy.store(false, Ordering::Release);
        }
    }
}

fn serve(
    mut stream: TcpStream,
    clients: &Clients,
    slot: usize,
    deadline: Instant,
) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    stream.set_nodelay(true)?;
    handshake(&mut stream, deadline)?;
    stream.set_read_timeout(None)?;

    let (tx, rx) = mpsc::sync_channel(HWM);
    let output = stream.try_clone()?;
    std::thread::scope(|scope| {
        let writer = std::thread::Builder::new()
            .spawn_scoped(scope, || write_packets(output, rx, &clients.stopped))?;
        let client = &clients.slots[slot];
        *client.queue.lock().unwrap() = Some(tx.clone());
        let result = read_commands(&mut stream, &client.subscribed, &tx);
        client.subscribed.store(false, Ordering::Release);
        *client.queue.lock().unwrap() = None;
        drop(tx);
        let _ = stream.shutdown(Shutdown::Both);
        let _ = writer.join();
        result
    })
}

fn write_packets(mut stream: TcpStream, rx: Receiver<Packet>, stopped: &AtomicBool) {
    while !stopped.load(Ordering::Relaxed) {
        let result = match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Packet::Block(bytes)) => stream.write_all(&bytes),
            Ok(Packet::Pong(bytes)) => stream.write_all(&bytes),
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if result.is_err() {
            break;
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

struct Handshake<'a>(&'a mut TcpStream, Instant);

impl Read for Handshake<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // Le même délai vaut pour tous les fragments, de la salutation à READY.
        let left = self.1.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.0.set_read_timeout(Some(left))?;
        self.0.read(buf)
    }
}

fn handshake(stream: &mut TcpStream, deadline: Instant) -> io::Result<()> {
    stream.write_all(&GREETING)?;
    let mut peer = Handshake(stream, deadline);
    let mut greeting = [0; 64];
    peer.read_exact(&mut greeting)?;
    if greeting[0] != 0xff
        || greeting[9] != 0x7f
        || greeting[10] < 3
        || greeting[12..32] != GREETING[12..32]
    {
        return Err(INVALID.into());
    }
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    stream.set_write_timeout(Some(left.min(WRITE_TIMEOUT)))?;
    stream.write_all(READY)?;
    let (flags, body) = read_frame(&mut Handshake(stream, deadline))?;
    if Instant::now() >= deadline {
        return Err(io::ErrorKind::TimedOut.into());
    }
    if flags & (COMMAND | MORE) != COMMAND || !subscriber_ready(&body) {
        return Err(INVALID.into());
    }
    stream.set_write_timeout(Some(WRITE_TIMEOUT))
}

fn read_frame(reader: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut flags = [0];
    reader.read_exact(&mut flags)?;
    let flags = flags[0];
    if flags & !(MORE | LONG | COMMAND) != 0 {
        return Err(INVALID.into());
    }
    let mut size = [0; 8];
    if flags & LONG != 0 {
        reader.read_exact(&mut size)?;
    } else {
        reader.read_exact(&mut size[7..])?;
    }
    let size = u64::from_be_bytes(size);
    if size > MAX_FRAME {
        return Err(INVALID.into());
    }
    let mut body = vec![0; size as usize];
    reader.read_exact(&mut body)?;
    Ok((flags, body))
}

fn command(body: &[u8]) -> Option<(&[u8], &[u8])> {
    let (&len, rest) = body.split_first()?;
    rest.split_at_checked(len as usize)
}

fn subscriber_ready(body: &[u8]) -> bool {
    fn socket_type(mut meta: &[u8]) -> Option<bool> {
        let mut found = None;
        while let Some((&len, rest)) = meta.split_first() {
            let (name, rest) = rest.split_at_checked(len as usize)?;
            let (size, rest) = rest.split_at_checked(4)?;
            let size = u32::from_be_bytes(size.try_into().ok()?) as usize;
            let (value, left) = rest.split_at_checked(size)?;
            meta = left;
            if name.eq_ignore_ascii_case(b"Socket-Type") {
                if found.is_some() {
                    return None;
                }
                found = Some(matches!(value, b"SUB" | b"XSUB"));
            }
        }
        found
    }

    matches!(command(body), Some((b"READY", properties)) if socket_type(properties) == Some(true))
}

fn read_commands(
    stream: &mut TcpStream,
    subscribed: &AtomicBool,
    tx: &SyncSender<Packet>,
) -> io::Result<()> {
    let mut subscriptions = HashMap::<Vec<u8>, usize>::new();
    let mut multipart = false;
    loop {
        let (flags, body) = read_frame(stream)?;
        let (add, topic) = if flags & COMMAND != 0 {
            if flags & MORE != 0 {
                return Err(INVALID.into());
            }
            match command(&body).ok_or(INVALID)? {
                (b"SUBSCRIBE", topic) => (true, topic),
                (b"CANCEL", topic) => (false, topic),
                (b"PING", ping) if ping.len() >= 2 => {
                    let context = &ping[2..ping.len().min(18)];
                    let mut pong = vec![COMMAND, (5 + context.len()) as u8, 4];
                    pong.extend_from_slice(b"PONG");
                    pong.extend_from_slice(context);
                    tx.send(Packet::Pong(pong))
                        .map_err(|_| io::ErrorKind::BrokenPipe)?;
                    continue;
                }
                _ => continue,
            }
        } else {
            let previous = multipart;
            multipart = flags & MORE != 0;
            match body.split_first() {
                Some((op @ (0 | 1), topic)) if !previous && !multipart => (*op == 1, topic),
                _ => continue,
            }
        };
        if add {
            if let Some(count) = subscriptions.get_mut(topic) {
                *count = count.saturating_add(1);
            } else if subscriptions.len() < MAX_SUBSCRIPTIONS {
                subscriptions.insert(topic.to_vec(), 1);
            } else {
                return Err(INVALID.into());
            }
        } else if let Some(count) = subscriptions.get_mut(topic) {
            *count -= 1;
            if *count == 0 {
                subscriptions.remove(topic);
            }
        }
        subscribed.store(
            subscriptions.keys().any(|p| TOPIC.starts_with(p)),
            Ordering::Release,
        );
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Abonné en mémoire pour vérifier les appels de la chaîne sans ouvrir de port.
    pub(crate) fn recording() -> (Publisher, impl Fn() -> Option<(Hash256, u32)>) {
        let clients = Arc::new(Clients::default());
        let (tx, rx) = mpsc::sync_channel(HWM);
        *clients.slots[0].queue.lock().unwrap() = Some(tx);
        clients.slots[0].subscribed.store(true, Ordering::Release);
        let publisher = Publisher {
            addr: "127.0.0.1:0".parse().unwrap(),
            clients,
            sequence: AtomicU32::new(0),
        };
        (publisher, move || {
            let Packet::Block(bytes) = rx.try_recv().ok()? else {
                return None;
            };
            let mut hash: Hash256 = bytes[13..45].try_into().unwrap();
            hash.reverse();
            Some((hash, u32::from_le_bytes(bytes[47..].try_into().unwrap())))
        })
    }

    fn publisher() -> Publisher {
        Publisher::start("127.0.0.1:0".parse().unwrap()).unwrap()
    }

    fn connect(p: &Publisher) -> TcpStream {
        let stream = TcpStream::connect(p.local_addr()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
    }

    fn greeting(stream: &mut TcpStream) {
        let mut bytes = [0; 64];
        stream.read_exact(&mut bytes).unwrap();
        let mut expected = b"\xff\0\0\0\0\0\0\0\0\x7f\x03\0NULL".to_vec();
        expected.resize(64, 0);
        assert_eq!(bytes.as_slice(), expected);
    }

    fn peer(p: &Publisher, kind: &[u8]) -> TcpStream {
        let mut stream = connect(p);
        greeting(&mut stream);
        // Comme libzmq, envoie la signature, la révision, puis le reste.
        let mut bytes = GREETING;
        bytes[8] = 1;
        bytes[11] = 1;
        for chunk in [&bytes[..10], &bytes[10..11], &bytes[11..]] {
            stream.write_all(chunk).unwrap();
        }
        let mut ready = b"\x04\x00\x05READY\x0bSocket-Type\0\0\0\0".to_vec();
        ready[1] = (ready.len() + kind.len() - 2) as u8;
        ready[23] = kind.len() as u8;
        ready.extend_from_slice(kind);
        stream.write_all(&ready).unwrap();
        let mut reply = [0; 27];
        stream.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"\x04\x19\x05READY\x0bSocket-Type\0\0\0\x03PUB");
        stream
    }

    fn ping(stream: &mut TcpStream) {
        // La réponse confirme aussi la lecture des abonnements qui précèdent.
        stream.write_all(b"\x04\x0a\x04PING\0\x0a123").unwrap();
        let mut pong = [0; 10];
        stream.read_exact(&mut pong).unwrap();
        assert_eq!(&pong, b"\x04\x08\x04PONG123");
    }

    fn subscribe(p: &Publisher) -> TcpStream {
        let mut stream = peer(p, b"SUB");
        stream.write_all(b"\0\x01\x01").unwrap();
        ping(&mut stream);
        stream
    }

    fn recv(stream: &mut TcpStream, hash: &Hash256, seq: u32) {
        let mut bytes = [0; 51];
        stream.read_exact(&mut bytes).unwrap();
        assert_eq!(bytes, notification(hash, seq));
    }

    fn quiet(stream: &mut TcpStream) {
        stream
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let e = stream.read_exact(&mut [0]).unwrap_err();
        assert!(matches!(
            e.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ));
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
    }

    #[test]
    fn exact_notification_bytes() {
        let hash = std::array::from_fn(|i| i as u8);
        let bytes = notification(&hash, 0x12345678);
        assert_eq!(&bytes, b"\x01\x09hashblock\x01\x20\x1f\x1e\x1d\x1c\x1b\x1a\x19\x18\x17\x16\x15\x14\x13\x12\x11\x10\x0f\x0e\x0d\x0c\x0b\x0a\x09\x08\x07\x06\x05\x04\x03\x02\x01\0\0\x04\x78\x56\x34\x12");
    }

    #[test]
    fn greeting_and_sequence() {
        let p = publisher();
        let hash = std::array::from_fn(|i| i as u8);
        p.publish(&hash);
        let mut stream = subscribe(&p);
        p.publish(&hash);
        recv(&mut stream, &hash, 1);
        p.publish(&hash);
        recv(&mut stream, &hash, 2);
    }

    #[test]
    fn subscriptions_and_ping() {
        let p = publisher();
        let mut stream = peer(&p, b"XSUB");
        let hash = [42; 32];
        // Un autre sujet et deux abonnements au même préfixe, dont un en trame longue.
        stream
            .write_all(b"\0\x06\x01autre\x02\0\0\0\0\0\0\0\x04\x01has\0\x04\x01has")
            .unwrap();
        ping(&mut stream);
        p.publish(&hash);
        recv(&mut stream, &hash, 0);
        stream.write_all(b"\0\x04\0has").unwrap();
        ping(&mut stream);
        p.publish(&hash);
        recv(&mut stream, &hash, 1);
        stream.write_all(b"\0\x04\0has").unwrap();
        ping(&mut stream);
        p.publish(&hash);
        quiet(&mut stream);
        stream.write_all(b"\x04\x0d\x09SUBSCRIBEhas").unwrap();
        ping(&mut stream);
        p.publish(&hash);
        recv(&mut stream, &hash, 3);
        stream.write_all(b"\x04\x0a\x06CANCELhas").unwrap();
        ping(&mut stream);
        p.publish(&hash);
        quiet(&mut stream);
    }

    fn closed(stream: &mut TcpStream) {
        match stream.read(&mut [0]) {
            Ok(0) => {}
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
            other => panic!("connexion encore ouverte : {other:?}"),
        }
    }

    #[test]
    fn refuses_oversized_frame_without_waiting_for_body() {
        let p = publisher();
        let mut stream = subscribe(&p);
        stream.write_all(b"\x02\0\0\0\0\0\0\x10\x01").unwrap();
        closed(&mut stream);
    }

    #[test]
    fn handshake_has_one_deadline_for_all_fragments() {
        let p = publisher();
        let mut stream = connect(&p);
        greeting(&mut stream);
        stream.write_all(&GREETING[..10]).unwrap();
        std::thread::sleep(Duration::from_secs(6));
        stream.write_all(&GREETING[10..11]).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(6)))
            .unwrap();
        closed(&mut stream);
    }

    #[test]
    fn a_stuck_subscriber_never_delays_publish_and_loses_its_place() {
        let p = publisher();
        let _stuck = subscribe(&p); // ne lit plus rien
        let end = Instant::now() + Duration::from_secs(30);
        while p.clients.slots[0].busy.load(Ordering::Acquire) {
            assert!(Instant::now() < end, "abonné bloqué jamais retiré");
            let start = Instant::now();
            for _ in 0..HWM {
                p.publish(&[7; 32]);
            }
            assert!(start.elapsed() < Duration::from_secs(1));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn full_house_refuses_then_frees_places() {
        let p = publisher();
        let mut all: Vec<_> = (0..MAX_CLIENTS).map(|_| subscribe(&p)).collect();
        closed(&mut connect(&p));
        p.publish(&[9; 32]);
        for stream in &mut all {
            recv(stream, &[9; 32], 0);
        }
        drop(all);
        let end = Instant::now() + Duration::from_secs(5);
        while p
            .clients
            .slots
            .iter()
            .any(|c| c.busy.load(Ordering::Acquire))
        {
            assert!(Instant::now() < end, "places jamais rendues");
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut again = subscribe(&p);
        p.publish(&[9; 32]);
        recv(&mut again, &[9; 32], 1);
    }
}
