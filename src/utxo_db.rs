//! Base UTXO persistante sur disque via `redb`, avec cache d'écriture en mémoire
//! et gestion des réorganisations via `BlockStore` + `UndoStore`.

use crate::block::Block;
use crate::header::{BlockHeader, Hash256};
use crate::message::Reader;
use crate::store::{BlockStore, UndoStore};
use crate::tx::OutPoint;
use crate::utxo::{
    connect_block_on, connect_block_with_mtp, disconnect_block_on, BlockUndo, Coin, CoinMap,
    ConnectError,
};
use redb::{Database, ReadableTable, TableDefinition};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io;
use std::path::Path;

const UTXO_TABLE: TableDefinition<&[u8; 36], &[u8]> = TableDefinition::new("utxo");
const META_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("meta");

const KEY_HEIGHT: &str = "height";
const KEY_TIP: &str = "tip";
const KEY_VERIFY_FROM: &str = "verify_from";

fn encode_key(op: &OutPoint) -> [u8; 36] {
    let mut k = [0u8; 36];
    k[..32].copy_from_slice(&op.txid);
    k[32..36].copy_from_slice(&op.vout.to_le_bytes());
    k
}

struct DbCoinView<'a> {
    db: &'a Database,
    dirty: &'a mut HashMap<OutPoint, Option<Coin>>,
}

impl<'a> DbCoinView<'a> {
    fn read_from_db(&self, op: &OutPoint) -> Result<Option<Coin>, ConnectError> {
        let key = encode_key(op);
        let rtx = self.db.begin_read().map_err(|_| ConnectError {
            reason: "utxo-db-read-error",
            tx_index: None,
        })?;
        let table = rtx.open_table(UTXO_TABLE).map_err(|_| ConnectError {
            reason: "utxo-db-table-error",
            tx_index: None,
        })?;
        let Some(guard) = table.get(&key).map_err(|_| ConnectError {
            reason: "utxo-db-get-error",
            tx_index: None,
        })?
        else {
            return Ok(None);
        };
        let mut r = Reader::new(guard.value());
        let coin = Coin::decode(&mut r).map_err(|_| ConnectError {
            reason: "utxo-db-decode-error",
            tx_index: None,
        })?;
        Ok(Some(coin))
    }
}

impl<'a> CoinMap for DbCoinView<'a> {
    fn contains_coin(&mut self, op: &OutPoint) -> Result<bool, ConnectError> {
        if let Some(entry) = self.dirty.get(op) {
            return Ok(entry.is_some());
        }
        Ok(self.read_from_db(op)?.is_some())
    }

    fn get_coin(&mut self, op: &OutPoint) -> Result<Option<Coin>, ConnectError> {
        if let Some(entry) = self.dirty.get(op) {
            return Ok(entry.clone());
        }
        self.read_from_db(op)
    }

    fn insert_coin(&mut self, op: OutPoint, coin: Coin) {
        self.dirty.insert(op, Some(coin));
    }

    fn remove_coin(&mut self, op: &OutPoint) -> Result<Option<Coin>, ConnectError> {
        if let Some(entry) = self.dirty.get(op) {
            let prev = entry.clone();
            if prev.is_some() {
                self.dirty.insert(op.clone(), None);
            }
            return Ok(prev);
        }
        let prev = self.read_from_db(op)?;
        if prev.is_some() {
            self.dirty.insert(op.clone(), None);
        }
        Ok(prev)
    }
}

pub struct UtxoDb {
    db: Database,
    dirty: HashMap<OutPoint, Option<Coin>>,
    height: u32,
    tip: Hash256,
    verify_from: u32,
    /// Dernier résultat de `total`, avec le bloc où il a été compté.
    counted: Option<(Hash256, u64, i64)>,
    /// Injection d'erreur pour les tests : si Some, flush échoue avant commit avec cette erreur.
    #[cfg(test)]
    fail_before_commit: Option<io::Error>,
    /// Écritures qui réussissent encore avant l'erreur injectée.
    #[cfg(test)]
    fail_after: u32,
}

impl UtxoDb {
    /// Ouvre ou crée une base UTXO `redb`.
    pub fn open(path: &Path) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let db = Database::builder()
            .set_cache_size(64 * 1024 * 1024) // Réduit à 64 Mo pour les petites machines
            .create(path)
            .map_err(|e| io::Error::other(e.to_string()))?;

        // Initialise les tables si absentes.
        let wtx = db
            .begin_write()
            .map_err(|e| io::Error::other(e.to_string()))?;
        {
            let _ = wtx
                .open_table(UTXO_TABLE)
                .map_err(|e| io::Error::other(e.to_string()))?;
            let mut meta = wtx
                .open_table(META_TABLE)
                .map_err(|e| io::Error::other(e.to_string()))?;
            if meta
                .get(KEY_HEIGHT)
                .map_err(|e| io::Error::other(e.to_string()))?
                .is_none()
            {
                meta.insert(KEY_HEIGHT, 0u32.to_le_bytes().as_slice())
                    .map_err(|e| io::Error::other(e.to_string()))?;
                meta.insert(KEY_TIP, BlockHeader::genesis().hash().as_slice())
                    .map_err(|e| io::Error::other(e.to_string()))?;
                meta.insert(KEY_VERIFY_FROM, 0u32.to_le_bytes().as_slice())
                    .map_err(|e| io::Error::other(e.to_string()))?;
            }
        }
        wtx.commit().map_err(|e| io::Error::other(e.to_string()))?;

        let rtx = db
            .begin_read()
            .map_err(|e| io::Error::other(e.to_string()))?;
        let meta = rtx
            .open_table(META_TABLE)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let height_bytes = meta
            .get(KEY_HEIGHT)
            .map_err(|e| io::Error::other(e.to_string()))?
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "meta height manquant"))?;
        let height = u32::from_le_bytes(
            height_bytes
                .value()
                .try_into()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "meta height invalide"))?,
        );
        let tip_bytes = meta
            .get(KEY_TIP)
            .map_err(|e| io::Error::other(e.to_string()))?
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "meta tip manquant"))?;
        let tip: Hash256 = tip_bytes
            .value()
            .try_into()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "meta tip invalide"))?;
        let verify_from = match meta
            .get(KEY_VERIFY_FROM)
            .map_err(|e| io::Error::other(e.to_string()))?
        {
            Some(v) => u32::from_le_bytes(v.value().try_into().unwrap_or([0; 4])),
            None => 0,
        };
        drop(meta);
        drop(rtx);

        Ok(UtxoDb {
            db,
            dirty: HashMap::new(),
            height,
            tip,
            verify_from,
            counted: None,
            #[cfg(test)]
            fail_before_commit: None,
            #[cfg(test)]
            fail_after: 0,
        })
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn tip(&self) -> Hash256 {
        self.tip
    }

    pub fn set_verify_from(&mut self, h: u32) {
        self.verify_from = h;
    }

    pub fn dirty_len(&self) -> usize {
        self.dirty.len()
    }

    pub fn get(&mut self, op: &OutPoint) -> Result<Option<Coin>, ConnectError> {
        let mut view = DbCoinView {
            db: &self.db,
            dirty: &mut self.dirty,
        };
        view.get_coin(op)
    }

    /// Applique un bloc et met à jour le cache en mémoire (appeler `flush` périodiquement).
    pub fn connect_block(&mut self, block: &Block, height: u32) -> Result<BlockUndo, ConnectError> {
        let mut view = DbCoinView {
            db: &self.db,
            dirty: &mut self.dirty,
        };
        connect_block_on(
            &mut view,
            &mut self.height,
            &mut self.tip,
            self.verify_from,
            block,
            height,
        )
    }

    /// Applique un bloc avec fournisseur de Median-Time-Past (`mtp`).
    pub fn connect_block_with_mtp(
        &mut self,
        block: &Block,
        height: u32,
        mtp: &mut dyn FnMut(u32) -> u32,
    ) -> Result<BlockUndo, ConnectError> {
        let mut view = DbCoinView {
            db: &self.db,
            dirty: &mut self.dirty,
        };
        connect_block_with_mtp(
            &mut view,
            &mut self.height,
            &mut self.tip,
            self.verify_from,
            block,
            height,
            Some(mtp),
        )
    }

    /// Déconnecte le bloc de pointe à l'aide de son `BlockUndo`.
    pub fn disconnect_block(
        &mut self,
        block: &Block,
        undo: &BlockUndo,
    ) -> Result<(), ConnectError> {
        let mut view = DbCoinView {
            db: &self.db,
            dirty: &mut self.dirty,
        };
        disconnect_block_on(&mut view, &mut self.height, &mut self.tip, block, undo)
    }

    /// Ramène l'ensemble UTXO à `target_height` en déconnectant les blocs un par un.
    pub fn reorg_to(
        &mut self,
        target_height: u32,
        blocks: &mut BlockStore,
        undos: &mut UndoStore,
    ) -> Result<(), String> {
        if target_height > self.height {
            return Err(format!(
                "reorg_to({target_height}) impossible depuis la hauteur {}",
                self.height
            ));
        }
        while self.height > target_height {
            let h = self.height;
            let raw = blocks
                .get(h)
                .map_err(|e| format!("lecture bloc {h}: {e}"))?
                .ok_or_else(|| format!("bloc {h} absent du BlockStore pour réorg"))?;
            let block = Block::parse(&raw).map_err(|e| format!("parse bloc {h}: {e}"))?;
            let undo = undos
                .get_undo(h)
                .map_err(|e| format!("lecture undo {h}: {e}"))?
                .ok_or_else(|| format!("undo {h} absent de l'UndoStore pour réorg"))?;
            self.disconnect_block(&block, &undo)
                .map_err(|e| format!("déconnexion bloc {h}: {e}"))?;
        }
        self.flush()
            .map_err(|e| format!("flush après réorg: {e}"))?;
        Ok(())
    }

    /// Vide le cache d'écriture dans une transaction atomique `redb`.
    /// Ne vide `dirty` qu'après le commit réussi pour garantir l'atomicité.
    pub fn flush(&mut self) -> io::Result<()> {
        let wtx = self
            .db
            .begin_write()
            .map_err(|e| io::Error::other(e.to_string()))?;
        let mut buf = Vec::new();
        {
            let mut utxo = wtx
                .open_table(UTXO_TABLE)
                .map_err(|e| io::Error::other(e.to_string()))?;
            let mut meta = wtx
                .open_table(META_TABLE)
                .map_err(|e| io::Error::other(e.to_string()))?;
            for (op, opt) in &mut self.dirty {
                match opt {
                    Some(coin) => {
                        buf.clear();
                        coin.encode(&mut buf);
                        utxo.insert(&encode_key(op), buf.as_slice())
                            .map_err(|e| io::Error::other(e.to_string()))?;
                    }
                    None => {
                        utxo.remove(&encode_key(op))
                            .map_err(|e| io::Error::other(e.to_string()))?;
                    }
                }
            }
            meta.insert(KEY_HEIGHT, self.height.to_le_bytes().as_slice())
                .map_err(|e| io::Error::other(e.to_string()))?;
            meta.insert(KEY_TIP, self.tip.as_slice())
                .map_err(|e| io::Error::other(e.to_string()))?;
            meta.insert(KEY_VERIFY_FROM, self.verify_from.to_le_bytes().as_slice())
                .map_err(|e| io::Error::other(e.to_string()))?;
        }
        // Injection d'erreur pour tests : échoue avant commit si configuré
        #[cfg(test)]
        if self.fail_before_commit.is_some() {
            if self.fail_after == 0 {
                return Err(self.fail_before_commit.take().unwrap());
            }
            self.fail_after -= 1;
        }
        let commit_result = wtx.commit().map_err(|e| io::Error::other(e.to_string()));
        // Ne vide dirty qu'après un commit réussi
        if commit_result.is_ok() {
            self.dirty.clear();
        }
        commit_result.map(|_| ())
    }

    /// Toutes les pièces non dépensées dont le script de sortie vaut `script` (parcours complet).
    pub fn scan_script(&mut self, script: &[u8]) -> io::Result<Vec<(OutPoint, Coin)>> {
        self.scan_scripts(&[script.to_vec()])
    }

    /// Pièces non dépensées dont le script est l'un de `scripts`, en un seul parcours.
    pub fn scan_scripts(&mut self, scripts: &[Vec<u8>]) -> io::Result<Vec<(OutPoint, Coin)>> {
        let wanted: std::collections::HashSet<&[u8]> =
            scripts.iter().map(|s| s.as_slice()).collect();
        self.flush()?;
        let rtx = self
            .db
            .begin_read()
            .map_err(|e| io::Error::other(e.to_string()))?;
        let utxo = rtx
            .open_table(UTXO_TABLE)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let mut out = Vec::new();
        for item in utxo.iter().map_err(|e| io::Error::other(e.to_string()))? {
            let (k, v) = item.map_err(|e| io::Error::other(e.to_string()))?;
            let coin = Coin::decode(&mut Reader::new(v.value()))?;
            if wanted.contains(coin.script.as_slice()) {
                let key = k.value();
                let mut txid = [0u8; 32];
                txid.copy_from_slice(&key[..32]);
                let vout = u32::from_le_bytes(key[32..36].try_into().unwrap());
                out.push((OutPoint { txid, vout }, coin));
            }
        }
        Ok(out)
    }

    /// Nombre et valeur de toutes les pièces non dépensées, comptées une à une.
    pub fn total(&mut self) -> io::Result<(u64, i64)> {
        if let Some((tip, count, value)) = self.counted {
            if tip == self.tip {
                return Ok((count, value));
            }
        }
        self.flush()?;
        let rtx = self
            .db
            .begin_read()
            .map_err(|e| io::Error::other(e.to_string()))?;
        let utxo = rtx
            .open_table(UTXO_TABLE)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let (mut count, mut value) = (0, 0);
        for item in utxo.iter().map_err(|e| io::Error::other(e.to_string()))? {
            let (_, v) = item.map_err(|e| io::Error::other(e.to_string()))?;
            count += 1;
            value += Coin::decode(&mut Reader::new(v.value()))?.value;
        }
        self.counted = Some((self.tip, count, value));
        Ok((count, value))
    }

    /// Hash déterministe de l'ensemble UTXO (ordre lexicographique des clés `txid||vout`).
    pub fn utxo_hash(&mut self) -> io::Result<Hash256> {
        self.flush()?;
        let rtx = self
            .db
            .begin_read()
            .map_err(|e| io::Error::other(e.to_string()))?;
        let utxo = rtx
            .open_table(UTXO_TABLE)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let mut h = Sha256::new();
        h.update(self.height.to_le_bytes());
        h.update(self.tip);
        for item in utxo.iter().map_err(|e| io::Error::other(e.to_string()))? {
            let (k, v) = item.map_err(|e| io::Error::other(e.to_string()))?;
            h.update(k.value());
            h.update((v.value().len() as u32).to_le_bytes());
            h.update(v.value());
        }
        let first = h.finalize();
        Ok(Sha256::digest(first).into())
    }

    /// Définit une erreur à injecter avant commit lors du prochain `flush()`.
    /// Réservé aux tests.
    #[cfg(test)]
    pub fn set_fail_before_commit(&mut self, err: io::Error) {
        self.set_fail_flush_after(0, err);
    }

    /// Fait échouer un seul `flush()`, après `ok` écritures réussies. Réservé aux tests.
    #[cfg(test)]
    pub fn set_fail_flush_after(&mut self, ok: u32, err: io::Error) {
        self.fail_before_commit = Some(err);
        self.fail_after = ok;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tx::{Transaction, TxIn, TxOut};
    use std::path::PathBuf;

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "lcc-utxodb-{name}-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn cb_block(prev: Hash256, height: u32, val: i64) -> Block {
        let cb = Transaction {
            version: 1,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: [0u8; 32],
                    vout: 0xffff_ffff,
                },
                script_sig: [crate::block::encode_bip34_height(height), vec![0x00]].concat(),
                sequence: 0xffff_ffff,
            }],
            outputs: vec![TxOut {
                value: val,
                script_pubkey: vec![0x51],
            }],
            witnesses: vec![],
            lock_time: 0,
        };
        let mut header = BlockHeader {
            version: 1,
            prev_block: prev,
            merkle_root: [0u8; 32],
            time: crate::params::chain().genesis_time + height,
            bits: crate::params::chain().genesis_bits,
            nonce: height,
        };
        let mut b = Block {
            header,
            txs: vec![cb],
        };
        let (mr, _) = b.compute_merkle_root();
        header.merkle_root = mr;
        b.header = header;
        b
    }

    #[test]
    fn unflushed_changes_are_not_persisted() {
        let dir = tmp_dir("unflushed_changes");
        let db_path = dir.join("utxo.redb");
        let mut blocks = BlockStore::open(&dir.join("blocks")).unwrap();
        let mut undos = UndoStore::open(&dir.join("blocks")).unwrap();

        let b1 = cb_block(BlockHeader::genesis().hash(), 1, 5_000_000_000);
        let b2 = cb_block(b1.header.hash(), 2, 5_000_000_000);

        // Connecter b1 et le flusher
        {
            let mut db = UtxoDb::open(&db_path).unwrap();
            let u1 = db.connect_block(&b1, 1).unwrap();
            blocks.put(1, &b1.serialize(true)).unwrap();
            undos.put_undo(1, &u1).unwrap();
            db.flush().unwrap();
            assert_eq!(db.height(), 1);
        }

        // Connecter b2 mais ne pas flush
        {
            let mut db = UtxoDb::open(&db_path).unwrap();
            let u2 = db.connect_block(&b2, 2).unwrap();
            blocks.put(2, &b2.serialize(true)).unwrap();
            undos.put_undo(2, &u2).unwrap();
            assert_eq!(db.height(), 2);
            // dirty contient b2 non persisté
            assert_eq!(db.dirty_len(), 1);
        }

        // Fermer sans flush et rouvrir
        let mut db = UtxoDb::open(&db_path).unwrap();
        // Seuls les changements flushés doivent être persistés
        assert_eq!(db.height(), 1);
        assert_eq!(db.dirty_len(), 0);
        // b2 ne doit pas être dans l'UTXO persisté
        assert!(db
            .get(&OutPoint {
                txid: b2.txs[0].txid(),
                vout: 0
            })
            .unwrap()
            .is_none());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn flush_preserves_height_and_tip() {
        let dir = tmp_dir("flush_height_tip");
        let db_path = dir.join("utxo.redb");
        let mut blocks = BlockStore::open(&dir.join("blocks")).unwrap();
        let mut undos = UndoStore::open(&dir.join("blocks")).unwrap();

        let b1 = cb_block(BlockHeader::genesis().hash(), 1, 5_000_000_000);
        let b2 = cb_block(b1.header.hash(), 2, 5_000_000_000);

        {
            let mut db = UtxoDb::open(&db_path).unwrap();
            let _u1 = db.connect_block(&b1, 1).unwrap();
            blocks.put(1, &b1.serialize(true)).unwrap();
            undos.put_undo(1, &_u1).unwrap();
            let _u2 = db.connect_block(&b2, 2).unwrap();
            blocks.put(2, &b2.serialize(true)).unwrap();
            undos.put_undo(2, &_u2).unwrap();
            let h_before = db.height();
            let tip_before = db.tip();
            db.flush().unwrap();
            assert_eq!(db.height(), h_before);
            assert_eq!(db.tip(), tip_before);
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn flush_reopen_reorg() {
        let dir = tmp_dir("flush_success");
        let db_path = dir.join("utxo.redb");
        let mut blocks = BlockStore::open(&dir.join("blocks")).unwrap();
        let mut undos = UndoStore::open(&dir.join("blocks")).unwrap();

        let b1 = cb_block(BlockHeader::genesis().hash(), 1, 5_000_000_000);
        let b2 = cb_block(b1.header.hash(), 2, 5_000_000_000);
        let b3 = cb_block(b2.header.hash(), 3, 5_000_000_000);

        {
            let mut db = UtxoDb::open(&db_path).unwrap();
            let _u1 = db.connect_block(&b1, 1).unwrap();
            blocks.put(1, &b1.serialize(true)).unwrap();
            undos.put_undo(1, &_u1).unwrap();
            let _u2 = db.connect_block(&b2, 2).unwrap();
            blocks.put(2, &b2.serialize(true)).unwrap();
            undos.put_undo(2, &_u2).unwrap();
            let _u3 = db.connect_block(&b3, 3).unwrap();
            blocks.put(3, &b3.serialize(true)).unwrap();
            undos.put_undo(3, &_u3).unwrap();
            db.flush().unwrap();
        }

        // Réouverture + réorg vers la hauteur 1.
        let mut db = UtxoDb::open(&db_path).unwrap();
        assert_eq!(db.height(), 3);
        db.reorg_to(1, &mut blocks, &mut undos).unwrap();
        assert_eq!(db.height(), 1);
        assert_eq!(db.dirty_len(), 0);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn flush_failure_before_commit_preserves_dirty_and_recovers() {
        let dir = tmp_dir("flush_failure_before_commit");
        let db_path = dir.join("utxo.redb");
        let mut blocks = BlockStore::open(&dir.join("blocks")).unwrap();
        let mut undos = UndoStore::open(&dir.join("blocks")).unwrap();

        let b1 = cb_block(BlockHeader::genesis().hash(), 1, 5_000_000_000);
        let b2 = cb_block(b1.header.hash(), 2, 5_000_000_000);

        // Connecter b1 et le flusher
        {
            let mut db = UtxoDb::open(&db_path).unwrap();
            let _u1 = db.connect_block(&b1, 1).unwrap();
            blocks.put(1, &b1.serialize(true)).unwrap();
            undos.put_undo(1, &_u1).unwrap();
            db.flush().unwrap();
            assert_eq!(db.height(), 1);
        }

        // Connecter b2 (dirty contient b2) - on garde la même instance db
        let mut db = UtxoDb::open(&db_path).unwrap();
        let u2 = db.connect_block(&b2, 2).unwrap();
        blocks.put(2, &b2.serialize(true)).unwrap();
        undos.put_undo(2, &u2).unwrap();
        assert_eq!(db.dirty_len(), 1);

        // Premier flush : injection d'erreur avant commit
        db.set_fail_before_commit(io::Error::other("injected flush failure"));
        let err = db.flush().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Other);
        assert!(err.to_string().contains("injected flush failure"));
        // dirty doit être intact
        assert_eq!(db.dirty_len(), 1);

        // Deuxième flush : succès (même instance)
        db.flush().unwrap();
        assert_eq!(db.height(), 2);
        assert_eq!(db.dirty_len(), 0);
        // b2 est maintenant persisté
        assert!(db
            .get(&OutPoint {
                txid: b2.txs[0].txid(),
                vout: 0
            })
            .unwrap()
            .is_some());

        // Réouverture : modifications persistées
        drop(db);
        let mut db = UtxoDb::open(&db_path).unwrap();
        assert_eq!(db.height(), 2);
        assert_eq!(db.dirty_len(), 0);
        assert!(db
            .get(&OutPoint {
                txid: b2.txs[0].txid(),
                vout: 0
            })
            .unwrap()
            .is_some());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn redb_connect_flush_reopen_and_reorg() {
        let dir = tmp_dir("reorg");
        let db_path = dir.join("utxo.redb");
        let mut blocks = BlockStore::open(&dir.join("blocks")).unwrap();
        let mut undos = UndoStore::open(&dir.join("blocks")).unwrap();

        let b1 = cb_block(BlockHeader::genesis().hash(), 1, 5_000_000_000);
        let b2 = cb_block(b1.header.hash(), 2, 5_000_000_000);

        let hash_at_1;
        {
            let mut db = UtxoDb::open(&db_path).unwrap();
            let u1 = db.connect_block(&b1, 1).unwrap();
            blocks.put(1, &b1.serialize(true)).unwrap();
            undos.put_undo(1, &u1).unwrap();
            hash_at_1 = db.utxo_hash().unwrap();

            let u2 = db.connect_block(&b2, 2).unwrap();
            blocks.put(2, &b2.serialize(true)).unwrap();
            undos.put_undo(2, &u2).unwrap();
            db.flush().unwrap();
            assert_eq!(db.height(), 2);
        }

        // Réouverture + réorg vers la hauteur 1.
        let mut db = UtxoDb::open(&db_path).unwrap();
        assert_eq!(db.height(), 2);
        assert_eq!(db.tip(), b2.header.hash());
        db.reorg_to(1, &mut blocks, &mut undos).unwrap();
        assert_eq!(db.height(), 1);
        assert_eq!(db.tip(), b1.header.hash());
        assert_eq!(db.utxo_hash().unwrap(), hash_at_1);
        let op1 = OutPoint {
            txid: b1.txs[0].txid(),
            vout: 0,
        };
        let op2 = OutPoint {
            txid: b2.txs[0].txid(),
            vout: 0,
        };
        assert!(db.get(&op1).unwrap().is_some());
        assert!(db.get(&op2).unwrap().is_none());

        std::fs::remove_dir_all(&dir).ok();
    }
}
