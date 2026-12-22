//! Transactions : parsing et sérialisation (avec ou sans témoin segwit), txid / wtxid.
//! Suit `CTransaction` de Bitcoin Core 0.16 (sur laquelle LCC est basé).

use crate::header::{sha256d, Hash256};
use crate::message::{put_varint, Reader};
use std::io;

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OutPoint {
    pub txid: Hash256, // ordre interne
    pub vout: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxIn {
    pub prevout: OutPoint,
    pub script_sig: Vec<u8>,
    pub sequence: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxOut {
    pub value: i64,
    pub script_pubkey: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transaction {
    pub version: i32,
    pub inputs: Vec<TxIn>,
    pub outputs: Vec<TxOut>,
    /// Vide si la transaction n'a pas de témoin, sinon une entrée par input.
    pub witnesses: Vec<Vec<Vec<u8>>>,
    pub lock_time: u32,
}

impl Transaction {
    pub fn has_witness(&self) -> bool {
        self.witnesses.iter().any(|w| !w.is_empty())
    }

    pub fn is_coinbase(&self) -> bool {
        self.inputs.len() == 1
            && self.inputs[0].prevout.txid == [0u8; 32]
            && self.inputs[0].prevout.vout == 0xffff_ffff
    }

    /// Identifiant sans témoin (ordre interne).
    pub fn txid(&self) -> Hash256 {
        sha256d(&self.serialize(false))
    }

    /// Identifiant avec témoin (ordre interne).
    pub fn wtxid(&self) -> Hash256 {
        sha256d(&self.serialize(true))
    }

    pub fn serialize(&self, with_witness: bool) -> Vec<u8> {
        let witness = with_witness && self.has_witness();
        let mut b = Vec::new();
        b.extend_from_slice(&self.version.to_le_bytes());
        if witness {
            b.push(0x00); // marqueur
            b.push(0x01); // flag
        }
        put_varint(&mut b, self.inputs.len() as u64);
        for i in &self.inputs {
            b.extend_from_slice(&i.prevout.txid);
            b.extend_from_slice(&i.prevout.vout.to_le_bytes());
            put_varint(&mut b, i.script_sig.len() as u64);
            b.extend_from_slice(&i.script_sig);
            b.extend_from_slice(&i.sequence.to_le_bytes());
        }
        put_varint(&mut b, self.outputs.len() as u64);
        for o in &self.outputs {
            b.extend_from_slice(&o.value.to_le_bytes());
            put_varint(&mut b, o.script_pubkey.len() as u64);
            b.extend_from_slice(&o.script_pubkey);
        }
        if witness {
            for w in &self.witnesses {
                put_varint(&mut b, w.len() as u64);
                for item in w {
                    put_varint(&mut b, item.len() as u64);
                    b.extend_from_slice(item);
                }
            }
        }
        b.extend_from_slice(&self.lock_time.to_le_bytes());
        b
    }

    pub fn from_bytes(data: &[u8]) -> io::Result<Transaction> {
        let mut r = Reader::new(data);
        let tx = Transaction::parse(&mut r)?;
        if r.remaining() != 0 {
            return Err(bad("octets en trop après la transaction"));
        }
        Ok(tx)
    }

    /// Lit une transaction (même logique que `UnserializeTransaction` de Bitcoin Core).
    pub fn parse(r: &mut Reader) -> io::Result<Transaction> {
        let version = r.i32()?;
        let mut n_in = r.compact_size()?;
        let mut flags = 0u8;
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();

        if n_in == 0 {
            // Soit un marqueur segwit, soit une transaction sans input.
            flags = r.u8()?;
            if flags != 0 {
                n_in = r.compact_size()?;
                inputs = read_inputs(r, n_in)?;
                let n_out = r.compact_size()?;
                outputs = read_outputs(r, n_out)?;
            }
        } else {
            inputs = read_inputs(r, n_in)?;
            let n_out = r.compact_size()?;
            outputs = read_outputs(r, n_out)?;
        }

        let mut witnesses = Vec::new();
        if flags & 1 != 0 {
            flags ^= 1;
            for _ in 0..inputs.len() {
                let n_items = r.compact_size()?;
                if n_items as usize > r.remaining() {
                    return Err(bad("nombre d'éléments de témoin absurde"));
                }
                let mut items = Vec::new();
                for _ in 0..n_items {
                    let len = r.compact_size()? as usize;
                    items.push(r.take(len)?.to_vec());
                }
                witnesses.push(items);
            }
            if !witnesses.iter().any(|w| !w.is_empty()) {
                return Err(bad("témoin superflu"));
            }
        }
        if flags != 0 {
            return Err(bad("données optionnelles de transaction inconnues"));
        }

        let lock_time = r.u32()?;
        Ok(Transaction {
            version,
            inputs,
            outputs,
            witnesses,
            lock_time,
        })
    }

    /// Poids de la transaction (`base_size * 3 + total_size`, BIP141).
    pub fn weight(&self) -> usize {
        self.serialize(false).len() * (crate::params::WITNESS_SCALE_FACTOR - 1)
            + self.serialize(true).len()
    }

    /// Taille virtuelle (`ceil(weight / 4)`).
    pub fn vsize(&self) -> usize {
        (self.weight() + crate::params::WITNESS_SCALE_FACTOR - 1)
            / crate::params::WITNESS_SCALE_FACTOR
    }

    /// `IsFinalTx` (BIP113 si `block_time` est le MTP).
    pub fn is_final(&self, block_height: u32, block_time: u32) -> bool {
        if self.lock_time == 0 {
            return true;
        }
        let target = if self.lock_time < crate::params::LOCKTIME_THRESHOLD {
            block_height
        } else {
            block_time
        };
        if self.lock_time < target {
            return true;
        }
        self.inputs.iter().all(|txin| txin.sequence == 0xffff_ffff)
    }
}

fn read_inputs(r: &mut Reader, n: u64) -> io::Result<Vec<TxIn>> {
    if n as usize > r.remaining() {
        return Err(bad("nombre d'inputs absurde"));
    }
    let mut v = Vec::new();
    for _ in 0..n {
        let mut txid = [0u8; 32];
        txid.copy_from_slice(r.take(32)?);
        let vout = r.u32()?;
        let len = r.compact_size()? as usize;
        let script_sig = r.take(len)?.to_vec();
        let sequence = r.u32()?;
        v.push(TxIn {
            prevout: OutPoint { txid, vout },
            script_sig,
            sequence,
        });
    }
    Ok(v)
}

fn read_outputs(r: &mut Reader, n: u64) -> io::Result<Vec<TxOut>> {
    if n as usize > r.remaining() {
        return Err(bad("nombre d'outputs absurde"));
    }
    let mut v = Vec::new();
    for _ in 0..n {
        let value = r.i64()?;
        let len = r.compact_size()? as usize;
        let script_pubkey = r.take(len)?.to_vec();
        v.push(TxOut {
            value,
            script_pubkey,
        });
    }
    Ok(v)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::header::{hex_to_internal, internal_to_hex};
    use crate::params;

    pub fn unhex(s: &str) -> Vec<u8> {
        (0..s.len() / 2)
            .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    }

    /// Coinbase du bloc genesis (199 octets), reconstruite depuis chainparams.cpp.
    pub const GENESIS_TX_HEX: &str = "01000000010000000000000000000000000000000000000000000000000000000000000000ffffffff4804ffff001d0104404e592054696d65732030352f4f63742f32303131205374657665204a6f62732c204170706c65e280997320566973696f6e6172792c2044696573206174203536ffffffff0100f2052a010000004341040184710fa689ad5023690c80f3a49c8f13f8d45b8c857fbcbc8bc4a8e4d3eb4b10f4d4604fa08dce601aaf0f470216fe1b51850b4acf21b179c45070ac7b03a9ac00000000";

    #[test]
    fn genesis_tx_parses_and_matches_merkle_root() {
        let raw = unhex(GENESIS_TX_HEX);
        let tx = Transaction::from_bytes(&raw).unwrap();
        assert!(tx.is_coinbase());
        assert_eq!(tx.outputs.len(), 1);
        assert_eq!(tx.outputs[0].value, 50 * params::COIN * params::COIN_SCALE);
        assert_eq!(tx.serialize(true), raw);
        assert_eq!(tx.txid(), hex_to_internal(params::GENESIS_MERKLE_ROOT));
        assert_eq!(internal_to_hex(&tx.wtxid()), params::GENESIS_MERKLE_ROOT);
    }

    #[test]
    fn segwit_roundtrip() {
        let tx = Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: [7u8; 32],
                    vout: 1,
                },
                script_sig: vec![],
                sequence: 0xffff_fffe,
            }],
            outputs: vec![TxOut {
                value: 12345,
                script_pubkey: vec![0x00, 0x14, 1, 2, 3],
            }],
            witnesses: vec![vec![vec![0xaa; 71], vec![0xbb; 33]]],
            lock_time: 500,
        };
        let with = tx.serialize(true);
        let without = tx.serialize(false);
        assert_eq!(&with[4..6], &[0x00, 0x01]);
        assert_ne!(tx.txid(), tx.wtxid());
        assert_eq!(Transaction::from_bytes(&with).unwrap(), tx);
        // sans témoin on retrouve la même transaction, sans le champ witnesses
        let stripped = Transaction::from_bytes(&without).unwrap();
        assert!(stripped.witnesses.is_empty());
        assert_eq!(stripped.txid(), tx.txid());
    }

    #[test]
    fn rejects_garbage() {
        assert!(Transaction::from_bytes(&[1, 0, 0, 0]).is_err());
        let mut raw = unhex(GENESIS_TX_HEX);
        raw.push(0);
        assert!(Transaction::from_bytes(&raw).is_err());
    }
}
