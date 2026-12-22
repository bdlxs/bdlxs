//! Encodage des messages P2P (en-tête de 24 octets) et lecture d'un payload.

use crate::header::sha256d;
use std::io::{self, Read, Write};

/// Taille maximale d'un payload accepté (4 Mo, comme Bitcoin Core).
pub const MAX_PAYLOAD: usize = 4_000_000;

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

pub fn write_message<W: Write>(
    w: &mut W,
    magic: [u8; 4],
    command: &str,
    payload: &[u8],
) -> io::Result<()> {
    assert!(command.len() <= 12);
    let mut buf = Vec::with_capacity(24 + payload.len());
    buf.extend_from_slice(&magic);
    let mut cmd = [0u8; 12];
    cmd[..command.len()].copy_from_slice(command.as_bytes());
    buf.extend_from_slice(&cmd);
    buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    buf.extend_from_slice(&sha256d(payload)[..4]);
    buf.extend_from_slice(payload);
    w.write_all(&buf)?;
    w.flush()
}

pub fn read_message<R: Read>(r: &mut R, magic: [u8; 4]) -> io::Result<(String, Vec<u8>)> {
    read_message_max(r, magic, MAX_PAYLOAD)
}

/// Comme `read_message`, contenu limité à `max` octets : au-delà, refusé avant d'être lu.
pub fn read_message_max<R: Read>(
    r: &mut R,
    magic: [u8; 4],
    max: usize,
) -> io::Result<(String, Vec<u8>)> {
    let mut h = [0u8; 24];
    r.read_exact(&mut h)?;
    if h[0..4] != magic {
        return Err(bad("magic invalide"));
    }
    let end = h[4..16].iter().position(|b| *b == 0).unwrap_or(12);
    let command = String::from_utf8_lossy(&h[4..4 + end]).into_owned();
    let len = u32::from_le_bytes(h[16..20].try_into().unwrap()) as usize;
    if len > max {
        return Err(bad("message trop gros"));
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    if sha256d(&payload)[..4] != h[20..24] {
        return Err(bad("checksum invalide"));
    }
    Ok((command, payload))
}

/// Entier de taille variable (CompactSize).
pub fn put_varint(buf: &mut Vec<u8>, n: u64) {
    match n {
        0..=0xfc => buf.push(n as u8),
        0xfd..=0xffff => {
            buf.push(0xfd);
            buf.extend_from_slice(&(n as u16).to_le_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            buf.push(0xfe);
            buf.extend_from_slice(&(n as u32).to_le_bytes());
        }
        _ => {
            buf.push(0xff);
            buf.extend_from_slice(&n.to_le_bytes());
        }
    }
}

/// Lecteur séquentiel sur un payload.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Reader { data, pos: 0 }
    }

    pub fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.data.len() - self.pos < n {
            return Err(bad("fin de message inattendue"));
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    pub fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    /// CompactSize strict, comme `ReadCompactSize` de Bitcoin Core : encodage canonique
    /// obligatoire et valeur <= 32 Mo.
    pub fn compact_size(&mut self) -> io::Result<u64> {
        let first = self.take(1)?[0];
        let n = match first {
            0xfd => {
                let v = u16::from_le_bytes(self.take(2)?.try_into().unwrap()) as u64;
                if v < 0xfd {
                    return Err(bad("compact size non canonique"));
                }
                v
            }
            0xfe => {
                let v = u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as u64;
                if v < 0x1_0000 {
                    return Err(bad("compact size non canonique"));
                }
                v
            }
            0xff => {
                let v = u64::from_le_bytes(self.take(8)?.try_into().unwrap());
                if v < 0x1_0000_0000 {
                    return Err(bad("compact size non canonique"));
                }
                v
            }
            n => n as u64,
        };
        if n > 0x0200_0000 {
            return Err(bad("compact size trop grand"));
        }
        Ok(n)
    }

    pub fn i32(&mut self) -> io::Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn i64(&mut self) -> io::Result<i64> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    pub fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    pub fn varint(&mut self) -> io::Result<u64> {
        let first = self.take(1)?[0];
        Ok(match first {
            0xfd => u16::from_le_bytes(self.take(2)?.try_into().unwrap()) as u64,
            0xfe => u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as u64,
            0xff => u64::from_le_bytes(self.take(8)?.try_into().unwrap()),
            n => n as u64,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verack_checksum_is_the_well_known_one() {
        let mut out = Vec::new();
        write_message(&mut out, crate::params::chain().magic, "verack", &[]).unwrap();
        assert_eq!(out.len(), 24);
        assert_eq!(&out[20..24], &[0x5d, 0xf6, 0xe0, 0xe2]);
    }

    #[test]
    fn message_roundtrip() {
        let mut out = Vec::new();
        write_message(
            &mut out,
            crate::params::chain().magic,
            "ping",
            &[1, 2, 3, 4, 5, 6, 7, 8],
        )
        .unwrap();
        let (cmd, payload) = read_message(&mut &out[..], crate::params::chain().magic).unwrap();
        assert_eq!(cmd, "ping");
        assert_eq!(payload, vec![1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn varint_roundtrip() {
        for n in [
            0u64,
            1,
            0xfc,
            0xfd,
            0xffff,
            0x1_0000,
            0xffff_ffff,
            0x1_0000_0000,
        ] {
            let mut b = Vec::new();
            put_varint(&mut b, n);
            assert_eq!(Reader::new(&b).varint().unwrap(), n);
        }
    }
}
