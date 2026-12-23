//! Stockage sur disque : en-têtes (fichier unique) et blocs (fichiers `blkNNNNN.dat` + index par hauteur).
//!
//! - `HeaderStore` garde tous les en-têtes depuis le genesis dans `headers.dat` (80 octets par
//!   en-tête) et seulement les hashes en mémoire (32 octets par bloc).
//! - `BlockStore` ajoute les blocs bruts (avec témoins) à la suite dans `blocks/blkNNNNN.dat` ;
//!   `blocks.idx` associe chaque hauteur de la chaîne principale à (fichier, offset, taille).

use crate::header::{BlockHeader, Hash256};
use crate::params;
use crate::utxo::BlockUndo;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

// ---------------------------------------------------------------------------------------------
// En-têtes
// ---------------------------------------------------------------------------------------------

const HDR_MAGIC: &[u8; 8] = b"MNAHDR01";

/// Conteneur d'en-têtes de la chaîne active (indexé par hauteur).
pub trait HeaderSink {
    fn height(&self) -> u32;
    fn tip_hash(&self) -> Hash256;
    fn locator(&self) -> Vec<Hash256>;
    /// Revient au bloc `hash` s'il est connu ; `false` si le point de fork est introuvable.
    fn rewind_to(&mut self, hash: &Hash256) -> bool;
    fn push(&mut self, h: BlockHeader, hash: Hash256) -> Result<(), String>;
}

pub struct HeaderStore {
    file: File,
    /// `hashes[i]` est le hash du bloc de hauteur `i + 1` (le genesis est connu).
    hashes: Vec<Hash256>,
}

impl HeaderStore {
    /// Ouvre (ou crée) le fichier et recharge la chaîne en vérifiant le chaînage depuis le genesis.
    pub fn open(path: &Path) -> io::Result<HeaderStore> {
        let mut hashes = Vec::new();
        let mut magic = Vec::new();
        if path.exists() {
            File::open(path)?.take(8).read_to_end(&mut magic)?;
        }
        if magic.len() < 8 && HDR_MAGIC.starts_with(&magic) {
            // Fichier neuf, ou arrêt brutal pendant sa création.
            let mut f = File::create(path)?;
            f.write_all(HDR_MAGIC)?;
            f.sync_data()?;
        } else if magic != HDR_MAGIC {
            return Err(bad("fichier d'en-têtes invalide"));
        } else {
            let mut r = BufReader::new(File::open(path)?);
            r.read_exact(&mut [0u8; 8])?;
            let len = fs::metadata(path)?.len();
            let mut prev = BlockHeader::genesis().hash();
            let mut raw = [0u8; 80];
            for _ in 0..(len - 8) / 80 {
                r.read_exact(&mut raw)?;
                let h = BlockHeader::deserialize(&raw);
                if h.prev_block != prev {
                    break;
                }
                prev = h.hash();
                hashes.push(prev);
            }
            // Fin abîmée par un arrêt brutal : coupée au dernier en-tête chaîné. L'appelant
            // reconstruit la suite depuis les blocs.
            let good = 8 + 80 * hashes.len() as u64;
            if good != len {
                eprintln!(
                    "headers.dat : fin abîmée retirée après la hauteur {}",
                    hashes.len()
                );
                let f = OpenOptions::new().write(true).open(path)?;
                f.set_len(good)?;
                f.sync_data()?;
            }
        }
        let mut file = OpenOptions::new().read(true).write(true).open(path)?;
        file.seek(SeekFrom::End(0))?;
        Ok(HeaderStore { file, hashes })
    }

    /// Hash du bloc de hauteur `h` (0 = genesis), s'il est connu.
    pub fn hash_at(&self, h: u32) -> Option<Hash256> {
        if h == 0 {
            Some(BlockHeader::genesis().hash())
        } else {
            self.hashes.get(h as usize - 1).copied()
        }
    }

    /// Lit l'en-tête à la hauteur `h` depuis `headers.dat`.
    pub fn header_at(&mut self, h: u32) -> io::Result<Option<BlockHeader>> {
        if h == 0 {
            return Ok(Some(BlockHeader::genesis()));
        }
        if h as usize > self.hashes.len() {
            return Ok(None);
        }
        let pos = 8 + (h as u64 - 1) * 80;
        self.file.seek(SeekFrom::Start(pos))?;
        let mut raw = [0u8; 80];
        self.file.read_exact(&mut raw)?;
        self.file.seek(SeekFrom::End(0))?;
        Ok(Some(BlockHeader::deserialize(&raw)))
    }

    /// Median-Time-Past des 11 derniers blocs se terminant à `h` (BIP113).
    pub fn median_time_past(&mut self, h: u32) -> io::Result<u32> {
        let count = (h + 1).min(11);
        let mut times = Vec::with_capacity(count as usize);
        for i in 0..count {
            let hdr = self
                .header_at(h - i)?
                .ok_or_else(|| bad("en-tête manquant pour MTP"))?;
            times.push(hdr.time);
        }
        times.sort_unstable();
        Ok(times[times.len() / 2])
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.file.sync_data()
    }

    fn truncate_to(&mut self, n: usize) -> io::Result<()> {
        // Le fichier d'abord : s'il ne peut pas être raccourci, rien n'a changé.
        self.file.set_len(8 + 80 * n as u64)?;
        self.hashes.truncate(n);
        self.file.seek(SeekFrom::End(0))?;
        Ok(())
    }
}

impl HeaderSink for HeaderStore {
    fn height(&self) -> u32 {
        self.hashes.len() as u32
    }

    fn tip_hash(&self) -> Hash256 {
        self.hashes
            .last()
            .copied()
            .unwrap_or_else(|| BlockHeader::genesis().hash())
    }

    /// Locator : les 10 derniers hashes, puis pas doublé, puis le genesis.
    fn locator(&self) -> Vec<Hash256> {
        let n = self.hashes.len();
        let mut loc = Vec::new();
        let mut k = 0usize;
        let mut step = 1usize;
        while k < n {
            loc.push(self.hashes[n - 1 - k]);
            if loc.len() >= 10 {
                step *= 2;
            }
            k += step;
        }
        loc.push(BlockHeader::genesis().hash());
        loc
    }

    fn rewind_to(&mut self, hash: &Hash256) -> bool {
        if let Some(i) = self.hashes.iter().rposition(|x| x == hash) {
            return self.truncate_to(i + 1).is_ok();
        }
        if *hash == BlockHeader::genesis().hash() {
            return self.truncate_to(0).is_ok();
        }
        false
    }

    fn push(&mut self, h: BlockHeader, hash: Hash256) -> Result<(), String> {
        if h.prev_block != self.tip_hash() {
            return Err("en-tête qui ne prolonge pas la pointe".into());
        }
        let end = 8 + 80 * self.hashes.len() as u64;
        // Position et longueur imposées : le reste d'une écriture ratée est recouvert.
        let write = |f: &mut File| {
            f.set_len(end)?;
            f.seek(SeekFrom::Start(end))?;
            f.write_all(&h.serialize())
        };
        if let Err(e) = write(&mut self.file) {
            let _ = self.file.set_len(end);
            return Err(e.to_string());
        }
        self.hashes.push(hash);
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Blocs
// ---------------------------------------------------------------------------------------------

const IDX_ENTRY: u64 = 16;
const RECORD_HEADER: u64 = 8;
const DEFAULT_MAX_FILE: u64 = 128 * 1024 * 1024;

/// Octets gardés au plus en attente d'un `sync` : au-delà, `put` le fait lui-même.
const MAX_PENDING: usize = 32 * 1024 * 1024;

/// Enregistrement écrit, pas encore confirmé sur le disque.
struct Pending {
    height: u32,
    no: u32,
    offset: u64,
    raw: Vec<u8>,
}

struct ChunkedStore {
    dir: PathBuf,
    prefix: &'static str,
    idx: File,
    cur_no: u32,
    cur: File,
    cur_len: u64,
    max_file: u64,
    /// Écrit depuis le dernier `sync` réussi.
    pending: Vec<Pending>,
    /// Le dernier `sync` a échoué.
    suspect: bool,
    /// Fait échouer le prochain `sync` (tests).
    #[cfg(test)]
    fail_sync: bool,
}

fn chunk_path(dir: &Path, prefix: &str, no: u32) -> PathBuf {
    dir.join(format!("{prefix}{no:05}.dat"))
}

impl ChunkedStore {
    fn open_with(
        dir: &Path,
        prefix: &'static str,
        idx_name: &str,
        max_file: u64,
    ) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let idx = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(idx_name))?;
        let mut cur_no = 0u32;
        while chunk_path(dir, prefix, cur_no + 1).exists() {
            cur_no += 1;
        }
        let cur = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(chunk_path(dir, prefix, cur_no))?;
        let cur_len = cur.metadata()?.len();
        Ok(ChunkedStore {
            dir: dir.to_path_buf(),
            prefix,
            idx,
            cur_no,
            cur,
            cur_len,
            max_file,
            pending: Vec::new(),
            suspect: false,
            #[cfg(test)]
            fail_sync: false,
        })
    }

    fn put(&mut self, height: u32, raw: &[u8]) -> io::Result<()> {
        // Déjà écrit (nouvel essai après une erreur de disque) : ne pas remplir le disque.
        let entry = self.entry(height).ok().flatten();
        if let Some((no, offset, _)) = entry.filter(|(_, _, l)| *l as usize == raw.len()) {
            if matches!(self.get(height), Ok(Some(old)) if old == raw) {
                if !self.pending.iter().any(|w| w.height == height) {
                    // Écrit avant un arrêt, peut-être jamais confirmé : à réécrire.
                    self.keep(height, no, offset, raw);
                    self.suspect = true;
                }
                return Ok(());
            }
        }
        if self.pending.iter().map(|w| w.raw.len()).sum::<usize>() > MAX_PENDING {
            self.sync()?;
        }
        let buf = record(raw);
        let size = buf.len() as u64;
        if self.cur_len > 0 && self.cur_len + size > self.max_file {
            if let Err(e) = self.cur.sync_data() {
                self.suspect = true;
                return Err(e);
            }
            self.cur = OpenOptions::new()
                .read(true)
                .append(true)
                .create(true)
                .open(chunk_path(&self.dir, self.prefix, self.cur_no + 1))?;
            self.cur_no += 1;
            self.cur_len = 0;
        }
        let offset = self.cur_len;
        // Reste d'une écriture ratée : retiré, sinon ce bloc ne serait pas où l'index le dit.
        if self.cur.metadata()?.len() != self.cur_len {
            self.cur.set_len(self.cur_len)?;
        }
        if let Err(e) = self.cur.write_all(&buf) {
            let _ = self.cur.set_len(self.cur_len);
            return Err(e);
        }
        self.cur_len += size;

        self.put_entry(height, self.cur_no, offset, raw.len() as u32)?;
        self.keep(height, self.cur_no, offset, raw);
        Ok(())
    }

    fn entry(&mut self, height: u32) -> io::Result<Option<(u32, u64, u32)>> {
        let pos = height as u64 * IDX_ENTRY;
        if pos + IDX_ENTRY > self.idx.metadata()?.len() {
            return Ok(None);
        }
        let mut e = [0u8; IDX_ENTRY as usize];
        self.idx.seek(SeekFrom::Start(pos))?;
        self.idx.read_exact(&mut e)?;
        let len = u32::from_le_bytes(e[12..16].try_into().unwrap());
        if len == 0 {
            return Ok(None);
        }
        Ok(Some((
            u32::from_le_bytes(e[0..4].try_into().unwrap()),
            u64::from_le_bytes(e[4..12].try_into().unwrap()),
            len,
        )))
    }

    fn have(&mut self, height: u32) -> bool {
        matches!(self.entry(height), Ok(Some(_)))
    }

    fn get(&mut self, height: u32) -> io::Result<Option<Vec<u8>>> {
        let Some((no, offset, len)) = self.entry(height)? else {
            return Ok(None);
        };
        let mut f = File::open(chunk_path(&self.dir, self.prefix, no))?;
        f.seek(SeekFrom::Start(offset))?;
        let mut head = [0u8; RECORD_HEADER as usize];
        f.read_exact(&mut head)?;
        if head[0..4] != params::chain().magic
            || u32::from_le_bytes(head[4..8].try_into().unwrap()) != len
        {
            return Err(bad("enregistrement de bloc corrompu"));
        }
        let mut raw = vec![0u8; len as usize];
        f.read_exact(&mut raw)?;
        Ok(Some(raw))
    }

    fn sync(&mut self) -> io::Result<()> {
        if self.suspect {
            self.rewrite_pending()?;
        }
        if let Err(e) = self.sync_files() {
            self.suspect = true;
            return Err(e);
        }
        self.pending.clear();
        self.suspect = false;
        Ok(())
    }

    fn sync_files(&mut self) -> io::Result<()> {
        #[cfg(test)]
        if std::mem::take(&mut self.fail_sync) {
            return Err(io::Error::other("fsync raté"));
        }
        self.cur.sync_data()?;
        self.idx.sync_data()
    }

    /// Réécrit au même endroit ce qui a été écrit depuis le dernier `sync` réussi : après un
    /// `sync` raté, le système peut croire ces données sur le disque alors qu'elles n'y sont
    /// pas, ou les avoir déjà oubliées. D'où la copie gardée en mémoire.
    fn rewrite_pending(&mut self) -> io::Result<()> {
        let pending = std::mem::take(&mut self.pending);
        let res = pending.iter().try_for_each(|w| self.rewrite(w));
        let mut files: Vec<u32> = pending.iter().map(|w| w.no).collect();
        self.pending = pending;
        res?;
        files.sort_unstable();
        files.dedup();
        for no in files {
            self.open_chunk(no)?.sync_data()?;
        }
        Ok(())
    }

    fn rewrite(&mut self, w: &Pending) -> io::Result<()> {
        let mut f = self.open_chunk(w.no)?;
        f.seek(SeekFrom::Start(w.offset))?;
        f.write_all(&record(&w.raw))?;
        self.put_entry(w.height, w.no, w.offset, w.raw.len() as u32)
    }

    fn open_chunk(&self, no: u32) -> io::Result<File> {
        OpenOptions::new()
            .write(true)
            .open(chunk_path(&self.dir, self.prefix, no))
    }

    /// Retient un enregistrement jusqu'au prochain `sync` réussi.
    fn keep(&mut self, height: u32, no: u32, offset: u64, raw: &[u8]) {
        self.pending.retain(|w| w.height != height);
        self.pending.push(Pending {
            height,
            no,
            offset,
            raw: raw.to_vec(),
        });
    }

    fn put_entry(&mut self, height: u32, no: u32, offset: u64, len: u32) -> io::Result<()> {
        let mut e = [0u8; IDX_ENTRY as usize];
        e[0..4].copy_from_slice(&no.to_le_bytes());
        e[4..12].copy_from_slice(&offset.to_le_bytes());
        e[12..16].copy_from_slice(&len.to_le_bytes());
        self.idx.seek(SeekFrom::Start(height as u64 * IDX_ENTRY))?;
        self.idx.write_all(&e)
    }
}

/// Enregistrement tel qu'écrit : magic, longueur, données.
fn record(raw: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(RECORD_HEADER as usize + raw.len());
    buf.extend_from_slice(&params::chain().magic);
    buf.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    buf.extend_from_slice(raw);
    buf
}

pub struct BlockStore(ChunkedStore);

#[cfg(test)]
fn blk_path(dir: &Path, no: u32) -> PathBuf {
    chunk_path(dir, "blk", no)
}

impl BlockStore {
    pub fn open(dir: &Path) -> io::Result<BlockStore> {
        BlockStore::open_with(dir, DEFAULT_MAX_FILE)
    }

    pub fn open_with(dir: &Path, max_file: u64) -> io::Result<BlockStore> {
        Ok(BlockStore(ChunkedStore::open_with(
            dir,
            "blk",
            "blocks.idx",
            max_file,
        )?))
    }

    /// Enregistre le bloc brut de hauteur `height` (remplace l'entrée d'index existante).
    pub fn put(&mut self, height: u32, raw: &[u8]) -> io::Result<()> {
        self.0.put(height, raw)
    }

    pub fn have(&mut self, height: u32) -> bool {
        self.0.have(height)
    }

    /// Bloc brut de hauteur `height`, ou `None` s'il n'a jamais été enregistré.
    pub fn get(&mut self, height: u32) -> io::Result<Option<Vec<u8>>> {
        self.0.get(height)
    }

    pub fn sync(&mut self) -> io::Result<()> {
        self.0.sync()
    }
}

/// Stockage sur disque des données d'annulation (`revNNNNN.dat` + `undo.idx`).
pub struct UndoStore(ChunkedStore);

impl UndoStore {
    pub fn open(dir: &Path) -> io::Result<UndoStore> {
        UndoStore::open_with(dir, DEFAULT_MAX_FILE)
    }

    pub fn open_with(dir: &Path, max_file: u64) -> io::Result<UndoStore> {
        Ok(UndoStore(ChunkedStore::open_with(
            dir, "rev", "undo.idx", max_file,
        )?))
    }

    pub fn put_undo(&mut self, height: u32, undo: &BlockUndo) -> io::Result<()> {
        self.0.put(height, &undo.encode())
    }

    pub fn get_undo(&mut self, height: u32) -> io::Result<Option<BlockUndo>> {
        let Some(raw) = self.0.get(height)? else {
            return Ok(None);
        };
        Ok(Some(BlockUndo::decode(&raw)?))
    }

    pub fn have(&mut self, height: u32) -> bool {
        self.0.have(height)
    }

    pub fn sync(&mut self) -> io::Result<()> {
        self.0.sync()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lcc-{name}-{}-{}", std::process::id(), line!()));
        fs::remove_dir_all(&d).ok();
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn block_store_put_get_reopen_and_rollover() {
        let dir = tmp("blocks");
        let mut s = BlockStore::open_with(&dir, 100).unwrap(); // petits fichiers : force le changement
        assert!(!s.have(1));
        assert_eq!(s.get(1).unwrap(), None);
        s.put(1, &[1u8; 60]).unwrap();
        s.put(2, &[2u8; 60]).unwrap(); // dépasse 100 octets : nouveau fichier
        s.put(5, &[5u8; 10]).unwrap(); // trou dans les hauteurs
        assert!(blk_path(&dir, 1).exists());
        assert_eq!(s.get(1).unwrap().unwrap(), vec![1u8; 60]);
        assert_eq!(s.get(2).unwrap().unwrap(), vec![2u8; 60]);
        assert_eq!(s.get(5).unwrap().unwrap(), vec![5u8; 10]);
        assert!(!s.have(3));
        s.sync().unwrap();
        drop(s);

        let mut s = BlockStore::open_with(&dir, 100).unwrap();
        assert_eq!(s.get(2).unwrap().unwrap(), vec![2u8; 60]);
        s.put(2, &[9u8; 7]).unwrap(); // remplacement (cas d'une réorg)
        assert_eq!(s.get(2).unwrap().unwrap(), vec![9u8; 7]);
        fs::remove_dir_all(&dir).ok();
    }

    /// Chaîne de `n` faux en-têtes liés au genesis.
    fn fake_headers(n: usize) -> Vec<(BlockHeader, Hash256)> {
        let mut prev = BlockHeader::genesis().hash();
        let mut v = Vec::new();
        for i in 0..n {
            let h = BlockHeader {
                version: 1,
                prev_block: prev,
                merkle_root: [0; 32],
                time: i as u32,
                bits: 0,
                nonce: i as u32,
            };
            let hash = h.hash();
            v.push((h, hash));
            prev = hash;
        }
        v
    }

    #[test]
    fn header_store_roundtrip_locator_and_rewind() {
        let dir = tmp("hdr");
        let path = dir.join("headers.dat");
        let chain = fake_headers(50);
        {
            let mut s = HeaderStore::open(&path).unwrap();
            assert_eq!(s.height(), 0);
            for (h, hash) in &chain {
                s.push(*h, *hash).unwrap();
            }
            assert_eq!(s.height(), 50);
            assert_eq!(s.hash_at(0), Some(BlockHeader::genesis().hash()));
            assert_eq!(s.hash_at(50), Some(chain[49].1));
            assert_eq!(s.hash_at(51), None);
            let loc = s.locator();
            assert_eq!(loc[0], chain[49].1);
            assert_eq!(*loc.last().unwrap(), BlockHeader::genesis().hash());
            s.flush().unwrap();
        }
        let mut s = HeaderStore::open(&path).unwrap();
        assert_eq!(s.height(), 50);
        assert_eq!(s.tip_hash(), chain[49].1);

        assert!(s.rewind_to(&chain[29].1)); // retour à la hauteur 30
        assert_eq!(s.height(), 30);
        assert!(!s.rewind_to(&[3u8; 32]));
        s.push(chain[30].0, chain[30].1).unwrap();
        drop(s);
        let s = HeaderStore::open(&path).unwrap(); // le fichier a bien été tronqué puis prolongé
        assert_eq!(s.height(), 31);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn damaged_header_tail_is_cut() {
        // Coupure de courant : fin du fichier incomplète, remplie de zéros ou non chaînée.
        let chain = fake_headers(5);
        let raw: Vec<u8> = chain.iter().flat_map(|(h, _)| h.serialize()).collect();
        let stray = fake_headers(9)[8].0.serialize();
        for (n, tail) in [&[7u8; 33][..], &[0u8; 80], &[0u8; 200], &stray]
            .into_iter()
            .enumerate()
        {
            let dir = tmp(&format!("hdrtail{n}"));
            let path = dir.join("headers.dat");
            fs::write(&path, [&HDR_MAGIC[..], &raw, tail].concat()).unwrap();
            let mut s = HeaderStore::open(&path).unwrap();
            assert_eq!((s.height(), s.tip_hash()), (5, chain[4].1));
            assert_eq!(fs::metadata(&path).unwrap().len(), 8 + 5 * 80);
            let (h, hash) = fake_headers(6)[5];
            s.push(h, hash).unwrap();
            drop(s);
            assert_eq!(HeaderStore::open(&path).unwrap().height(), 6);
            fs::remove_dir_all(&dir).ok();
        }
        // Un fichier d'un autre genre n'est jamais modifié.
        let dir = tmp("hdrother");
        let path = dir.join("headers.dat");
        fs::write(&path, b"autre chose, a ne pas toucher").unwrap();
        assert!(HeaderStore::open(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"autre chose, a ne pas toucher");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn partial_write_does_not_shift_the_next_blocks() {
        let dir = tmp("partial");
        let mut s = BlockStore::open_with(&dir, 10_000).unwrap();
        s.put(1, &[1u8; 60]).unwrap();
        // Disque plein au milieu d'un bloc : des octets restent en fin de fichier.
        OpenOptions::new()
            .append(true)
            .open(blk_path(&dir, 0))
            .unwrap()
            .write_all(&[0xaa; 25])
            .unwrap();
        s.put(2, &[2u8; 60]).unwrap();
        s.put(3, &[3u8; 60]).unwrap();
        for h in 1..=3u8 {
            assert_eq!(s.get(h as u32).unwrap().unwrap(), vec![h; 60]);
        }
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn same_block_written_twice_takes_no_more_room() {
        let dir = tmp("twice");
        let mut s = BlockStore::open_with(&dir, 10_000).unwrap();
        s.put(1, &[1u8; 60]).unwrap();
        let len = || fs::metadata(blk_path(&dir, 0)).unwrap().len();
        let before = len();
        for _ in 0..5 {
            s.put(1, &[1u8; 60]).unwrap();
        }
        assert_eq!(len(), before);
        s.put(1, &[2u8; 60]).unwrap();
        assert_eq!(s.get(1).unwrap().unwrap(), vec![2u8; 60]);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn records_are_written_again_after_a_failed_sync() {
        // Après un fsync raté, le noyau peut oublier des données qu'il relit encore de sa
        // mémoire : tout ce qui n'était pas confirmé doit être réécrit, au même endroit.
        let dir = tmp("failsync");
        let mut s = BlockStore::open_with(&dir, 200).unwrap();
        s.put(1, &[1u8; 60]).unwrap();
        s.sync().unwrap();
        for h in 2..=5u8 {
            s.put(h as u32, &[h; 60]).unwrap(); // sur plusieurs fichiers
        }
        s.0.fail_sync = true;
        assert!(s.sync().is_err());
        let files: Vec<PathBuf> = (0..3).map(|n| blk_path(&dir, n)).collect();
        let state = || -> Vec<(std::time::SystemTime, u64)> {
            files
                .iter()
                .map(|f| fs::metadata(f).unwrap())
                .map(|m| (m.modified().unwrap(), m.len()))
                .collect()
        };
        let before = state();
        std::thread::sleep(std::time::Duration::from_millis(30));
        s.put(5, &[5u8; 60]).unwrap();
        s.sync().unwrap();
        for (b, a) in before.iter().zip(state()) {
            assert!(a.0 > b.0, "fichier non réécrit");
            assert_eq!(a.1, b.1, "réécrit au même endroit");
        }
        for h in 1..=5u8 {
            assert_eq!(s.get(h as u32).unwrap().unwrap(), vec![h; 60]);
        }
        let after = state();
        s.sync().unwrap();
        assert_eq!(state(), after, "une seule fois");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn data_lost_by_a_failed_sync_is_restored() {
        // Le système a oublié ce qu'il n'a pas pu écrire : relire le fichier ne suffit pas.
        let dir = tmp("lostsync");
        let mut s = BlockStore::open(&dir).unwrap();
        for h in 1..=3u8 {
            s.put(h as u32, &[h; 60]).unwrap();
        }
        s.0.fail_sync = true;
        assert!(s.sync().is_err());
        let len = fs::metadata(blk_path(&dir, 0)).unwrap().len();
        let f = OpenOptions::new()
            .write(true)
            .open(blk_path(&dir, 0))
            .unwrap();
        f.set_len(8).unwrap(); // en-tête du premier seul conservé
        f.set_len(len).unwrap();
        s.sync().unwrap();
        for h in 1..=3u8 {
            assert_eq!(s.get(h as u32).unwrap().unwrap(), vec![h; 60]);
        }
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn records_found_after_a_restart_are_written_again() {
        // `sync` raté puis programme relancé : le contenu relu n'est peut-être qu'en mémoire.
        let dir = tmp("restartsync");
        let mut s = BlockStore::open(&dir).unwrap();
        s.put(1, &[1; 60]).unwrap();
        s.0.fail_sync = true;
        assert!(s.sync().is_err());
        drop(s);
        let state = || {
            let m = fs::metadata(blk_path(&dir, 0)).unwrap();
            (m.modified().unwrap(), m.len())
        };
        let before = state();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let mut s = BlockStore::open(&dir).unwrap();
        s.put(1, &[1; 60]).unwrap();
        s.sync().unwrap();
        assert!(state().0 > before.0, "non réécrit");
        assert_eq!(state().1, before.1);
        fs::remove_dir_all(&dir).ok();
    }
}
