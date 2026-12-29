//! Paramètres de chaîne : réseau principal, réseau de test (`--testnet`) et regtest (tests locaux).
//! Les valeurs marquées « À CHOISIR » sont provisoires et seront figées avant le minage
//! du genesis principal.

use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Network {
    Main,
    Testnet,
    Regtest,
}

impl Network {
    pub fn name(self) -> &'static str {
        match self {
            Network::Main => "main",
            Network::Testnet => "testnet",
            Network::Regtest => "regtest",
        }
    }

    /// Réseau demandé par l'option `--main`, `--testnet` ou `--regtest`.
    pub fn from_flag(flag: &str) -> Option<Network> {
        [Network::Main, Network::Testnet, Network::Regtest]
            .into_iter()
            .find(|n| flag.strip_prefix("--") == Some(n.name()))
    }
}

#[derive(Debug)]
pub struct ChainParams {
    pub network: Network,
    pub name: &'static str,
    pub ticker: &'static str,
    pub magic: [u8; 4],
    pub p2p_port: u16,
    pub rpc_port: u16,
    pub stratum_port: u16,
    pub pubkey_prefix: u8,
    pub script_prefix: u8,
    pub bech32_hrp: &'static str,
    /// Cible la plus facile admise (compact).
    pub pow_limit_bits: u32,
    /// Cible des premiers blocs, tant que la fenêtre LWMA n'est pas remplie.
    pub start_bits: u32,
    pub genesis_time: u32,
    pub genesis_bits: u32,
    pub genesis_nonce: u32,
    pub genesis_message: &'static str,
    /// Merkle root du genesis (big-endian) ; zéros tant qu'il n'est pas miné.
    pub genesis_merkle_root: &'static str,
    /// Hash du genesis (big-endian, forme affichée) ; vide tant qu'il n'est pas miné.
    pub genesis_hash: &'static str,
    /// Premier bloc soumis à ASERT + secours ; `None` : jamais.
    pub asert_height: Option<u32>,
    /// Premier bloc au rythme `SLOW` (après `asert_height`) ; `None` : jamais.
    pub slow_height: Option<u32>,
    /// Bloc dès lequel la récompense est divisée par deux, et cible la plus facile admise à partir
    /// de lui (compact) ; `None` : jamais.
    pub hard: Option<(u32, u32)>,
    /// Premier bloc où RandomX est permis, et cible la plus facile de ses blocs (compact) ;
    /// `None` : jamais. Après le bloc qui suit celui de `hard`.
    pub cpu: Option<(u32, u32)>,
    /// Premier bloc avec un minimum SHA-256d abaissé, et nouvelle limite (compact).
    pub eased: Option<(u32, u32)>,
    /// Délai (secondes) après lequel un bloc devient définitif ; `None` : jamais.
    pub max_split: Option<u32>,
}

static MAIN: ChainParams = ChainParams {
    network: Network::Main,
    name: "BDLXS",
    ticker: "BXL",
    magic: [0xb3, 0x7a, 0xe1, 0x5d],
    p2p_port: 39735,
    rpc_port: 39736,
    stratum_port: 39737,
    pubkey_prefix: 53, // adresses « N… »
    script_prefix: 73, // adresses « W… »
    bech32_hrp: "bxl", // adresses « bxl1… » (absent de SLIP-0173)
    pow_limit_bits: 0x1d00ffff,
    start_bits: 0x1b04b0ed, // difficulté 13 970 : ~1 TH/s pour un bloc par minute
    genesis_time: 1797938362, // 2026-12-22 11:19:22 UTC
    genesis_bits: 0x1d00ffff, // difficulté 1 : genesis trouvable sur CPU
    genesis_nonce: 2161818382,
    genesis_message: "Euronews 22/12/2026 L'Europe durcit le ton face à la Chine, mais est-elle prête à en payer le prix ?",
    genesis_merkle_root: "0fd032f1886ecde96b8445b13c091f4dc1a1dab9a24440c285abd165aba6f858",
    genesis_hash: "00000000bc5af3eaeb3645bd8112dfcd58c3b6ef57817a5adf18a9829cdd267e",
    // Décidé par le propriétaire le 24/12/2026. Ne plus changer la hauteur une fois passée.
    asert_height: Some(2_100),
    // Choisi par le propriétaire le 24/12/2026. Ne plus changer la hauteur une fois publiée.
    slow_height: None, // rythme lent annulé en 1.3.0
    // Choisi par le propriétaire le 27/12/2026 : 25 BXL et difficulté 10 000 000 au moins. Ne plus
    // changer la hauteur une fois publiée.
    hard: Some((10_000, 0x1a01_ad7d)),
    // Choisi par le propriétaire le 28/12/2026 : 8 192 calculs au moins par bloc RandomX. Ne plus
    // changer la hauteur une fois publiée.
    cpu: Some((10_100, 0x1f08_0000)),
    eased: Some((10_300, 0x1b00_a7c5)), // difficulté d'au moins 100 000
    max_split: Some(7_200),
};

/// Réseau de test : mêmes règles que le réseau principal, puis celles à l'essai. Il part en LWMA
/// pour essayer aussi le passage de l'une à l'autre.
static TESTNET: ChainParams = ChainParams {
    network: Network::Testnet,
    name: "BDLXS-testnet",
    ticker: "tBXL",
    magic: [0xe6, 0x4b, 0x92, 0xc8],
    p2p_port: 59735,
    rpc_port: 59736,
    stratum_port: 59737,
    pubkey_prefix: 111,
    script_prefix: 196,
    bech32_hrp: "tbxl",
    // Minable avec un processeur : ~2,5 MH/s pour un bloc par minute au départ.
    pow_limit_bits: 0x1f00ffff,
    start_bits: 0x1d1ca500,
    genesis_time: 1798080640,
    genesis_bits: 0x1f00ffff,
    genesis_nonce: 84053,
    genesis_message: "BDLXS testnet 24/12/2026",
    genesis_merkle_root: "943f1516e3ef39b95cffb6d6411e31063cf08429672a4202914ac46e201a0eb1",
    genesis_hash: "0000e3187bbdd124de237ec6120fa7c10eaa595485662027180366b73083f2fa",
    asert_height: Some(300),
    slow_height: None,
    hard: None,
    cpu: None,
    eased: None,
    max_split: Some(7_200),
};

static REGTEST: ChainParams = ChainParams {
    network: Network::Regtest,
    name: "BDLXS-regtest",
    ticker: "rBXL",
    magic: [0xd9, 0x3c, 0x71, 0xa2],
    p2p_port: 49735,
    rpc_port: 49736,
    stratum_port: 49737,
    pubkey_prefix: 111,
    script_prefix: 196,
    bech32_hrp: "rbxl",
    pow_limit_bits: 0x207fffff,
    start_bits: 0x207fffff,
    genesis_time: 1_765_000_000,
    genesis_bits: 0x207fffff,
    genesis_nonce: 10,
    genesis_message: "regtest",
    genesis_merkle_root: "c2d12c0f3768d4a7c244d41d289ec6632eabee7490441a5fd03e78dc19d8cb4e",
    genesis_hash: "25e5a5f0eceb1de561f1423a51aec14807fbc54fb6d9521ac2ad6729c2290ce8",
    asert_height: None,
    slow_height: None,
    hard: None,
    cpu: None,
    eased: None,
    max_split: Some(7_200),
};

static SELECTED: OnceLock<Network> = OnceLock::new();

/// Choisit le réseau, une seule fois, au démarrage. Un second appel différent est ignoré
/// et renvoie `false`.
pub fn select(network: Network) -> bool {
    *SELECTED.get_or_init(|| network) == network
}

pub fn params_for(network: Network) -> &'static ChainParams {
    match network {
        Network::Main => &MAIN,
        Network::Testnet => &TESTNET,
        Network::Regtest => &REGTEST,
    }
}

/// Paramètres du réseau courant. Sans `select()`, le réseau principal (regtest sous `cargo test`).
pub fn chain() -> &'static ChainParams {
    let default = if cfg!(test) {
        Network::Regtest
    } else {
        Network::Main
    };
    params_for(*SELECTED.get().unwrap_or(&default))
}

/// Hauteur du premier bloc soumis à ASERT + secours. En regtest, `--asert-height` la choisit.
pub fn asert_height() -> Option<u32> {
    #[cfg(test)]
    if let Some(h) = TEST_ASERT_HEIGHT.with(|c| c.get()) {
        return Some(h);
    }
    REGTEST_ASERT_HEIGHT.get().copied().or(chain().asert_height)
}

static REGTEST_ASERT_HEIGHT: OnceLock<u32> = OnceLock::new();

/// Active ASERT en regtest à partir du bloc `height` (au moins 1). Refusé ailleurs.
pub fn set_asert_height(height: u32) -> Result<(), &'static str> {
    if chain().network != Network::Regtest {
        return Err("--asert-height n'existe qu'en --regtest");
    }
    if height == 0 {
        return Err("--asert-height commence à 1");
    }
    let _ = REGTEST_ASERT_HEIGHT.set(height);
    Ok(())
}

/// Hauteur du premier bloc au rythme `SLOW`. En regtest, `--slow-height` la choisit.
pub fn slow_height() -> Option<u32> {
    #[cfg(test)]
    if let Some(h) = TEST_SLOW_HEIGHT.with(|c| c.get()) {
        return Some(h);
    }
    REGTEST_SLOW_HEIGHT.get().copied().or(chain().slow_height)
}

static REGTEST_SLOW_HEIGHT: OnceLock<u32> = OnceLock::new();

/// Passe au rythme `SLOW` en regtest à partir du bloc `height`. Refusé ailleurs, et avant ASERT.
pub fn set_slow_height(height: u32) -> Result<(), &'static str> {
    if chain().network != Network::Regtest {
        return Err("--slow-height n'existe qu'en --regtest");
    }
    if asert_height().is_none_or(|a| height <= a) {
        return Err("--slow-height demande --asert-height, avec une hauteur plus basse");
    }
    let _ = REGTEST_SLOW_HEIGHT.set(height);
    Ok(())
}

/// Bloc du passage à 25 pièces et cible la plus facile dès ce bloc (voir `ChainParams::hard`).
pub fn hard() -> Option<(u32, u32)> {
    #[cfg(test)]
    if let Some(h) = TEST_HARD.with(|c| c.get()) {
        return Some(h);
    }
    chain().hard
}

/// Cible SHA-256d la plus facile admise au bloc `height`.
pub fn sha_limit_bits(height: u32) -> u32 {
    #[cfg(test)]
    let eased = TEST_EASED.with(|c| c.get()).or(chain().eased);
    #[cfg(not(test))]
    let eased = chain().eased;
    eased
        .filter(|(h, _)| height >= *h)
        .or_else(|| hard().filter(|(h, _)| height >= *h))
        .map_or(chain().pow_limit_bits, |(_, bits)| bits)
}

/// Premier bloc où RandomX est permis et sa cible la plus facile (voir `ChainParams::cpu`).
pub fn cpu() -> Option<(u32, u32)> {
    #[cfg(test)]
    if let Some(h) = TEST_CPU.with(|c| c.get()) {
        return Some(h);
    }
    let regtest = REGTEST_CPU_HEIGHT.get().map(|h| (*h, 0x207f_ffff));
    regtest.or(chain().cpu)
}

static REGTEST_CPU_HEIGHT: OnceLock<u32> = OnceLock::new();

/// Permet RandomX dès ce bloc en regtest. Refusé ailleurs.
pub fn set_cpu_height(height: u32) -> Result<(), &'static str> {
    if chain().network != Network::Regtest {
        return Err("--randomx-height n'existe qu'en --regtest");
    }
    if height < 3 {
        return Err("--randomx-height commence à 3");
    }
    let _ = REGTEST_CPU_HEIGHT.set(height);
    Ok(())
}

/// Rythme visé pour le bloc `height`.
pub fn pace(height: u32) -> &'static Pace {
    match slow_height() {
        Some(s) if height >= s => &SLOW,
        _ if cpu().is_some_and(|(h, _)| height >= h) => &MIXED,
        _ if hard().is_some_and(|(h, _)| height >= h) => &HARD,
        _ => &FAST,
    }
}

/// Un bloc que ce nœud a depuis ce temps (secondes) devient définitif (voir `finality`). `None` :
/// jamais. En regtest, `--max-split` le change.
pub fn max_split() -> Option<u32> {
    REGTEST_MAX_SPLIT.get().copied().or(chain().max_split)
}

static REGTEST_MAX_SPLIT: OnceLock<u32> = OnceLock::new();

/// Change ce délai en regtest. Refusé ailleurs.
pub fn set_max_split(seconds: u32) -> Result<(), &'static str> {
    if chain().network != Network::Regtest {
        return Err("--max-split n'existe qu'en --regtest");
    }
    let _ = REGTEST_MAX_SPLIT.set(seconds);
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// Activation propre à un test (chaque test a son fil).
    pub static TEST_ASERT_HEIGHT: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    pub static TEST_CPU: std::cell::Cell<Option<(u32, u32)>> = const { std::cell::Cell::new(None) };
    pub static TEST_SLOW_HEIGHT: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    pub static TEST_HARD: std::cell::Cell<Option<(u32, u32)>> = const { std::cell::Cell::new(None) };
    pub static TEST_EASED: std::cell::Cell<Option<(u32, u32)>> = const { std::cell::Cell::new(None) };
}

// --- Monnaie ----------------------------------------------------------------------------------
pub const COIN: i64 = 100_000_000;
pub const MAX_MONEY: i64 = 210_240_000 * COIN;

// --- Consensus --------------------------------------------------------------------------------
pub const TARGET_SPACING: u32 = 60;
pub const LWMA_WINDOW: u32 = 60;
/// Avec ASERT, avance permise à l'heure d'un bloc sur l'horloge locale.
pub const ASERT_MAX_FUTURE: u32 = 120;

/// Durées (secondes) d'ASERT et du secours.
#[derive(Debug, PartialEq, Eq)]
pub struct Pace {
    /// Temps visé entre deux blocs.
    pub spacing: u32,
    /// Retard sur l'horaire qui double la cible.
    pub half_life: u32,
    /// Secours : au-delà de ce temps depuis le bloc précédent, la cible double…
    pub rescue_start: u32,
    /// … puis double encore à chaque fois que ce temps s'écoule.
    pub rescue_step: u32,
    /// Un bloc ne devient définitif (voir `finality`) qu'avec autant de blocs au-dessus de lui.
    pub final_depth: u32,
    /// Blocs d'attente avant de dépenser une récompense de minage ; plus que `final_depth`.
    pub maturity: u32,
}

/// Un bloc par minute.
pub static FAST: Pace = Pace {
    spacing: TARGET_SPACING,
    half_life: 3_600,
    rescue_start: 1_200,
    rescue_step: 600,
    final_depth: 0,
    maturity: COINBASE_MATURITY,
};

/// `FAST` avec une difficulté minimale (voir `ChainParams::hard`) : les blocs peuvent se faire
/// attendre des heures si les mineurs partent, d'où les blocs exigés au-dessus d'un bloc définitif.
pub static HARD: Pace = Pace {
    final_depth: 6,
    ..FAST
};

/// `HARD` quand des blocs RandomX, presque sans poids, s'ajoutent aux blocs SHA-256d.
pub static MIXED: Pace = Pace {
    final_depth: 12,
    ..FAST
};

/// Tour des processeurs : un bloc RandomX une minute après le bloc SHA-256d qui l'a permis.
pub static CPU: Pace = Pace {
    half_life: 600,
    ..MIXED
};
/// Blocs regardés pour la difficulté RandomX.
pub const CPU_WINDOW: u32 = 60;

/// Un bloc toutes les 7 heures. Demi-vie de 2 jours, comme Bitcoin Cash : avec des durées
/// `SLOWDOWN` fois celles de `FAST`, la difficulté mettrait des mois à suivre les mineurs (voir
/// `research/sim/slow.md`).
pub static SLOW: Pace = Pace {
    spacing: TARGET_SPACING * SLOWDOWN,
    half_life: 2 * 86_400,
    rescue_start: 2 * 86_400,
    rescue_step: 86_400,
    final_depth: 6,
    maturity: 10,
};
pub const SLOWDOWN: u32 = 420;

pub const HALVING_INTERVAL: u32 = 2_102_400;
/// Valeur de `FAST` ; `coinbase_maturity` donne celle qui vaut à une hauteur.
pub const COINBASE_MATURITY: u32 = 100;
pub const MAX_FUTURE_BLOCK_TIME: u32 = 600;
/// Les 3 bits de tête de la version valent `001` (BIP9).
pub const VERSION_TOP_MASK: u32 = 0xE000_0000;
pub const VERSION_TOP_BITS: u32 = 0x2000_0000;
/// Bits que les mineurs peuvent rouler (BIP320).
pub const VERSION_ROLLING_MASK: u32 = 0x1fff_e000;
/// Bits de la version qui disent l'algorithme, dès le bloc de `cpu`. Hors du masque BIP320.
pub const VERSION_ALGO_MASK: u32 = 0x0f00;
pub const VERSION_RANDOMX: u32 = 0x0200;
pub const MAX_SCRIPT_SIZE: usize = 10_000;
pub const WITNESS_SCALE_FACTOR: usize = 4;
pub const MAX_BLOCK_WEIGHT: usize = 4_000_000;
pub const MAX_BLOCK_SIGOPS_COST: i64 = 80_000;
pub const LOCKTIME_THRESHOLD: u32 = 500_000_000;
pub const SEQUENCE_LOCKTIME_DISABLE_FLAG: u32 = 1 << 31;
pub const SEQUENCE_LOCKTIME_TYPE_FLAG: u32 = 1 << 22;
pub const SEQUENCE_LOCKTIME_MASK: u32 = 0x0000_ffff;
pub const SEQUENCE_LOCKTIME_GRANULARITY: u32 = 9;

/// Âge (en blocs) qu'une récompense doit avoir pour être dépensée dans le bloc `height`.
pub fn coinbase_maturity(height: u32) -> u32 {
    pace(height).maturity
}

/// Récompense de base du bloc `height`, hors frais.
pub fn block_subsidy(height: u32) -> i64 {
    match hard() {
        Some((h, _)) if height >= h => (25 * COIN)
            .checked_shr(height / HALVING_INTERVAL)
            .unwrap_or(0),
        _ => subsidy(height, slow_height()),
    }
}

/// Au rythme lent, un bloc crée ce que les `SLOWDOWN` blocs d'une minute qu'il remplace auraient
/// créé : même quantité par jour, mêmes dates des moitiés et même total.
fn subsidy(height: u32, slow: Option<u32>) -> i64 {
    match slow {
        Some(s) if height >= s => supply_with(height, slow) - supply_with(height - 1, slow),
        _ => (50 * COIN)
            .checked_shr(height / HALVING_INTERVAL)
            .unwrap_or(0),
    }
}

/// Pièces créées au plus jusqu'au bloc `tip` ; celles du genesis sont impossibles à dépenser.
pub fn supply(tip: u32) -> i64 {
    match hard() {
        Some((h, _)) if tip >= h => {
            issued(1, h as u64 - 1, 50 * COIN) + issued(h as u64, tip as u64, 25 * COIN)
        }
        _ => supply_with(tip, slow_height()),
    }
}

fn supply_with(tip: u32, slow: Option<u32>) -> i64 {
    // Dernier bloc d'une minute que `tip` vaut.
    let last = match slow {
        Some(s) if tip >= s => s as u64 - 1 + (tip - s + 1) as u64 * SLOWDOWN as u64,
        _ => tip as u64,
    };
    issued(1, last, 50 * COIN)
}

/// Pièces créées par les blocs d'une minute `height` à `last`, à `start` par bloc avant la première
/// moitié.
fn issued(mut height: u64, last: u64, start: i64) -> i64 {
    let mut total = 0;
    for era in 0..64 {
        let end = last.min((era + 1) * HALVING_INTERVAL as u64 - 1);
        if height > end {
            break;
        }
        total += (end - height + 1) as i64 * (start >> era);
        height = end + 1;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn difficulty(bits: u32) -> f64 {
        let t = |c: u32| (c & 0x00ff_ffff) as f64 * 256f64.powi((c >> 24) as i32 - 3);
        t(0x1d00ffff) / t(bits)
    }

    #[test]
    fn subsidy_schedule() {
        assert_eq!(block_subsidy(0), 50 * COIN);
        assert_eq!(block_subsidy(2_102_399), 50 * COIN);
        assert_eq!(block_subsidy(2_102_400), 25 * COIN);
        assert_eq!(block_subsidy(64 * 2_102_400), 0);
        let total: i64 = (0..64u32)
            .map(|i| block_subsidy(i * HALVING_INTERVAL) * HALVING_INTERVAL as i64)
            .sum();
        assert!((total - 210_240_000 * COIN).abs() <= COIN, "{total}");
        assert!(total <= MAX_MONEY);
    }

    #[test]
    fn supply_follows_the_halvings() {
        let era = HALVING_INTERVAL;
        assert_eq!(supply_with(0, None), 0);
        assert_eq!(supply_with(3, None), 150 * COIN);
        assert_eq!(supply_with(era, None), (50 * (era as i64 - 1) + 25) * COIN);
    }

    #[test]
    fn slow_pace_pays_what_the_replaced_blocks_would() {
        let s = 23_000;
        let lot = 50 * COIN * SLOWDOWN as i64;
        assert_eq!(lot, 21_000 * COIN);
        // Avant le changement, rien ne bouge.
        assert_eq!(subsidy(s - 1, Some(s)), 50 * COIN);
        assert_eq!(supply_with(s - 1, Some(s)), supply_with(s - 1, None));
        assert_eq!(subsidy(s, Some(s)), lot);
        // Le bloc à cheval sur la moitié (2 102 400) paie chaque part à son prix.
        let half = s + (HALVING_INTERVAL - s) / SLOWDOWN;
        assert_eq!(subsidy(half - 1, Some(s)), lot);
        assert!(subsidy(half, Some(s)) < lot && subsidy(half, Some(s)) > lot / 2);
        assert_eq!(subsidy(half + 1, Some(s)), lot / 2);
        let mut one_by_one = 0;
        for h in 1..=half + 10 {
            one_by_one += subsidy(h, Some(s));
        }
        assert_eq!(supply_with(half + 10, Some(s)), one_by_one);
        // Le total ne change pas d'une unité.
        assert_eq!(supply_with(u32::MAX, Some(s)), supply_with(u32::MAX, None));
        assert!(supply_with(u32::MAX, Some(s)) <= MAX_MONEY);
        assert_eq!(subsidy(u32::MAX, Some(s)), 0);
    }

    #[test]
    fn start_bits_matches_one_terahash() {
        let d = difficulty(params_for(Network::Main).start_bits);
        assert!((13_900.0..=14_100.0).contains(&d), "{d}");
        assert_eq!(params_for(Network::Main).pow_limit_bits, 0x1d00ffff);
    }

    #[test]
    fn networks_do_not_collide() {
        let m = params_for(Network::Main);
        let r = params_for(Network::Regtest);
        let t = params_for(Network::Testnet);
        for (a, b) in [(m, r), (m, t), (r, t)] {
            assert_ne!(a.magic, b.magic);
            assert_ne!(a.bech32_hrp, b.bech32_hrp);
            assert_ne!(a.genesis_hash, b.genesis_hash);
            assert_ne!(a.p2p_port, b.p2p_port);
            assert_ne!(a.rpc_port, b.rpc_port);
            assert_ne!(a.stratum_port, b.stratum_port);
        }
        for p in [m, t, r] {
            for (magic, pk, sh, hrp) in [
                ([0xc7, 0xe4, 0xba, 0xf8], 28u8, 5u8, "lcc"), // Litecoin Cash
                ([0xf9, 0xbe, 0xb4, 0xd9], 0, 5, "bc"),       // Bitcoin
                ([0xfa, 0xc3, 0xb6, 0xda], 30, 63, "dgb"),    // DigiByte
            ] {
                assert_ne!(p.magic, magic);
                assert_ne!(p.pubkey_prefix, pk);
                assert_ne!(p.script_prefix, sh);
                assert_ne!(p.bech32_hrp, hrp);
            }
            assert_ne!(p.pubkey_prefix, p.script_prefix);
        }
        // Préfixes Base58 du réseau principal : aucun préfixe (P2PKH ou P2SH) d'une monnaie connue.
        // BTC 0/5, LTC 48/50, LCC 28/50, DGB 30/63, DOGE 30/22, PPC 55/117, QTUM 58, DASH 76/16,
        // RVN 60, RDD 61, BLK 25, NMC 52, VTC 71, réseaux de test 111/196.
        let known = [
            0u8, 5, 48, 50, 28, 30, 63, 22, 55, 117, 58, 76, 16, 111, 196, 60, 61, 25, 52, 71,
        ];
        for prefix in [m.pubkey_prefix, m.script_prefix] {
            assert!(!known.contains(&prefix), "préfixe {prefix} déjà utilisé");
        }
    }

    #[test]
    fn activation_heights_are_fixed() {
        let m = params_for(Network::Main);
        assert_eq!((m.asert_height, m.max_split), (Some(2_100), Some(7_200)));
        assert_eq!(m.slow_height, None);
        assert_eq!(m.hard, Some((10_000, 0x1a01_ad7d)));
        let t = params_for(Network::Testnet);
        assert_eq!(t.hard, None);
        assert_eq!((t.asert_height, t.max_split), (Some(300), Some(7_200)));
    }

    #[test]
    fn network_flags() {
        assert_eq!(Network::from_flag("--main"), Some(Network::Main));
        assert_eq!(Network::from_flag("--testnet"), Some(Network::Testnet));
        assert_eq!(Network::from_flag("--regtest"), Some(Network::Regtest));
        for other in ["main", "--", "--node", "----main"] {
            assert_eq!(Network::from_flag(other), None);
        }
    }

    #[test]
    fn tests_run_on_regtest() {
        assert!(matches!(chain().network, Network::Regtest));
    }
}

#[cfg(test)]
mod hard_tests {
    use super::*;

    #[test]
    fn activations_follow_in_order() {
        for n in [Network::Main, Network::Testnet, Network::Regtest] {
            let p = params_for(n);
            assert!(p
                .cpu
                .is_none_or(|(h, _)| h > p.hard.map_or(3, |(hard, _)| hard + 1)));
            assert!(p.eased.is_none_or(|(h, _)| {
                p.hard.is_some_and(|(hard, _)| h > hard) && p.cpu.is_some_and(|(cpu, _)| h > cpu)
            }));
        }
        assert_eq!(params_for(Network::Main).cpu, Some((10_100, 0x1f08_0000)));
        assert_eq!(pace(20_000).final_depth, 0);
        TEST_CPU.with(|c| c.set(Some((20_000, 0x1f08_0000))));
        assert_eq!(
            (pace(19_999).final_depth, pace(20_000).final_depth),
            (0, 12)
        );
        assert_eq!(coinbase_maturity(20_000), COINBASE_MATURITY);
    }

    #[test]
    fn minimum_difficulty_is_ten_million() {
        let (_, bits) = params_for(Network::Main).hard.expect("prévu");
        let t = |c: u32| (c & 0x00ff_ffff) as f64 * 256f64.powi((c >> 24) as i32 - 3);
        let d = t(0x1d00_ffff) / t(bits);
        assert!((10_000_000.0..10_001_000.0).contains(&d), "{d}");
    }

    #[test]
    fn sha_minimum_difficulty_drops_at_10_300() {
        use crate::pow::U256;

        let main = params_for(Network::Main);
        assert_eq!(main.eased, Some((10_300, 0x1b00_a7c5)));
        assert_eq!(params_for(Network::Testnet).eased, None);
        assert_eq!(params_for(Network::Regtest).eased, None);
        TEST_HARD.with(|c| c.set(main.hard));
        TEST_CPU.with(|c| c.set(main.cpu));
        TEST_EASED.with(|c| c.set(main.eased));
        assert_eq!(sha_limit_bits(9_999), chain().pow_limit_bits);
        assert_eq!(sha_limit_bits(10_000), 0x1a01_ad7d);
        assert_eq!(sha_limit_bits(10_299), 0x1a01_ad7d);
        let bits = sha_limit_bits(10_300);
        assert_eq!(bits, 0x1b00_a7c5);
        let max = U256::from_compact(main.pow_limit_bits).div_u64(100_000);
        let target = U256::from_compact(bits);
        assert!(target <= max);
        assert!(U256::from_compact(target.to_compact() + 1) > max);
        assert_eq!(max.to_compact(), bits);
        for height in [10_299, 10_300, 10_301] {
            assert_eq!(block_subsidy(height), 25 * COIN);
            assert_eq!(pace(height).final_depth, 12);
            assert_eq!(coinbase_maturity(height), 100);
        }
    }

    #[test]
    fn reward_is_halved_from_its_height() {
        assert_eq!(block_subsidy(10_000), 50 * COIN);
        TEST_HARD.with(|c| c.set(Some((10_000, 0x1f00_ffff))));
        assert_eq!(block_subsidy(9_999), 50 * COIN);
        assert_eq!(block_subsidy(10_000), 25 * COIN);
        assert_eq!(block_subsidy(HALVING_INTERVAL - 1), 25 * COIN);
        assert_eq!(block_subsidy(HALVING_INTERVAL), 25 * COIN / 2);
        assert_eq!(block_subsidy(u32::MAX), 0);
    }

    #[test]
    fn the_maximum_supply_is_the_published_one() {
        TEST_HARD.with(|c| c.set(params_for(Network::Main).hard));
        assert_eq!(supply(u32::MAX), 10_536_994_976_873_600);
    }

    #[test]
    fn supply_is_the_sum_of_the_rewards() {
        TEST_HARD.with(|c| c.set(Some((10_000, 0x1f00_ffff))));
        let mut sum = 0;
        for h in 1..=HALVING_INTERVAL + 10 {
            sum += block_subsidy(h);
            if [
                9_999,
                10_000,
                10_001,
                HALVING_INTERVAL - 1,
                HALVING_INTERVAL + 10,
            ]
            .contains(&h)
            {
                assert_eq!(supply(h), sum, "bloc {h}");
            }
        }
    }

    #[test]
    fn a_final_block_needs_blocks_above_it() {
        TEST_HARD.with(|c| c.set(Some((10_000, 0x1f00_ffff))));
        assert_eq!(pace(9_999), &FAST);
        assert_eq!(pace(10_000).final_depth, 6);
        assert_eq!(pace(10_000).spacing, FAST.spacing);
        assert_eq!(coinbase_maturity(10_000), COINBASE_MATURITY);
    }
}
