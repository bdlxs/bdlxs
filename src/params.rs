//! Paramètres du réseau principal, copiés de `src/chainparams.cpp` (CMainParams)
//! et `src/chainparamsseeds.h` du dépôt litecoincash-project/litecoincash.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

/// Octets de début de message P2P (pchMessageStart).
pub const MAGIC: [u8; 4] = [0xc7, 0xe4, 0xba, 0xf8];
pub const DEFAULT_PORT: u16 = 62458;

/// Seed DNS.
pub const DNS_SEEDS: &[&str] = &["seeds.litecoinca.sh"];

/// Pairs fournis par l'utilisateur (addnode), essayés en premier.
pub const ADDNODES: &[&str] = &[
    "zpool.ca:62458",
    "p2p-spb.xyz:62458",
    "cryptopool.site:62458",
    "bowserlab.ddns.net:62458",
    "fenixpool.com:62458",
];

/// Pair IPv4 fixe qui a répondu au handshake (/LitecoinCashCore:0.16.4/).
/// Les anciennes IP de chainparamsseeds.h ne répondaient pas et ont été retirées.
pub const FIXED_SEEDS: &[[u8; 4]] = &[[92, 53, 224, 27]];

pub fn fixed_seed_addrs() -> Vec<SocketAddr> {
    FIXED_SEEDS
        .iter()
        .map(|o| SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::from(*o), DEFAULT_PORT)))
        .collect()
}

// --- Monnaie (amount.h) ----------------------------------------------------
/// Swap 10:1 par rapport à Litecoin.
pub const COIN_SCALE: i64 = 10;
/// 1 LCC en unités de base.
pub const COIN: i64 = 100_000_000 / COIN_SCALE;
pub const MAX_MONEY: i64 = 84_000_000 * COIN * COIN_SCALE;

// --- Genesis -------------------------------------------------------------
pub const GENESIS_VERSION: i32 = 1;
pub const GENESIS_TIME: u32 = 1_317_972_665;
pub const GENESIS_BITS: u32 = 0x1e0f_fff0;
pub const GENESIS_NONCE: u32 = 2_084_524_493;
/// Hash affiché (big-endian, comme dans l'explorateur / `uint256S`).
pub const GENESIS_HASH: &str = "12a765e31ffd4059bada1e25190f6e98c99d9714d334efa41a195a7e7e04bfe2";
pub const GENESIS_MERKLE_ROOT: &str =
    "97ddfbbae6be97fd6cdf3e7ca13232a3afff2353e29badfab7f73011edd4ced9";

// --- Préfixes d'adresses -------------------------------------------------
pub const PUBKEY_ADDRESS_PREFIX: u8 = 28;
pub const SCRIPT_ADDRESS_PREFIX: u8 = 5;
pub const SCRIPT_ADDRESS2_PREFIX: u8 = 50;
pub const SECRET_KEY_PREFIX: u8 = 176;
pub const BECH32_HRP: &str = "lcc";

// --- Consensus (extraits utiles à un client léger) -----------------------
pub const POW_FORK_TIME: u32 = 1_518_982_404; // changement de PoW (scrypt -> sha256d)
pub const LAST_SCRYPT_BLOCK: u32 = 1_371_111;
pub const POW_TARGET_SPACING: u32 = 150; // 2,5 min
pub const POW_TARGET_TIMESPAN: u32 = 302_400; // 3,5 jours
pub const DIFFICULTY_ADJUSTMENT_INTERVAL: u32 = POW_TARGET_TIMESPAN / POW_TARGET_SPACING; // 2016
pub const MINER_CONFIRMATION_WINDOW: u32 = 8064;
pub const RULE_CHANGE_ACTIVATION_THRESHOLD: u32 = 6048;

/// powLimit (chaîne Litecoin initiale), big-endian.
pub const POW_LIMIT_LTC: &str = "00000fffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
/// powLimitSHA (cible initiale après le fork), big-endian.
pub const POW_LIMIT_SHA: &str = "00000000ffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
/// powTypeLimits[0] (sha256d) et [1] (MinotaurX).
pub const POW_LIMIT_SHA256D: &str = POW_LIMIT_SHA;
pub const POW_LIMIT_MINOTAURX: &str =
    "000fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
pub const POW_LIMIT_HIVE: &str = "0fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";

/// Version de bloc à partir de laquelle le PoW est forcément sha256d
/// (cf. CBlockHeader::GetPoWHash).
pub const VERSION_SHA256_ONLY: i32 = 0x2000_0000;

/// Depuis MinotaurX (`ContextualCheckBlockHeader`) : octet de poids fort nul
/// ("old-versionbits") et type de bloc (bits 16-23) reconnu ("bad-blocktype").
/// Seuls les bits 0 à 15 peuvent varier.
pub const VERSION_FIXED_BITS_MINOTAURX: u32 = 0xffff_0000;
/// Bits que les mineurs peuvent rouler (BIP320 0x1fffe000 restreint aux bits 0-15).
pub const VERSION_ROLLING_MASK: u32 = 0x0000_e000;
pub const LWMA_AVERAGING_WINDOW: u32 = 90;

// --- Hive ----------------------------------------------------------------
pub const HIVE_NONCE_MARKER: u32 = 192;
pub const BEE_GESTATION_BLOCKS: u32 = 48 * 24;
pub const BEE_LIFESPAN_BLOCKS: u32 = 48 * 24 * 14;
pub const BEE_CREATION_ADDRESS: &str = "CReateLitecoinCashWorkerBeeXYs19YQ";
pub const HIVE_COMMUNITY_ADDRESS: &str = "CashCFfv8CmdWo6wyMGQWtmQnaToyhgsWr";
pub const MIN_BEE_COST: i64 = 10_000;
pub const BEE_COST_FACTOR: i64 = 2500;
pub const COMMUNITY_CONTRIB_FACTOR: i64 = 10;
pub const MIN_HIVE_CHECK_BLOCK: u32 = 1_537_566;
pub const HIVE_TARGET_ADJUST_AGGRESSION: u32 = 30;
pub const HIVE_BLOCK_SPACING_TARGET: u32 = 2;
pub const MAX_CONSECUTIVE_HIVE_BLOCKS: u32 = 2;
pub const HIVE_DIFFICULTY_WINDOW: u32 = 36;

// --- Déploiements BIP9 ---------------------------------------------------
#[derive(Debug, Clone, Copy)]
pub struct Bip9Deployment {
    pub bit: u8,
    pub start_time: i64,
    pub timeout: i64,
}

pub const DEPLOYMENT_CSV: Bip9Deployment = Bip9Deployment {
    bit: 0,
    start_time: 1_485_561_600,
    timeout: 1_517_356_801,
};
pub const DEPLOYMENT_SEGWIT: Bip9Deployment = Bip9Deployment {
    bit: 1,
    start_time: 1_485_561_600,
    timeout: 1_517_356_801,
};
pub const DEPLOYMENT_HIVE: Bip9Deployment = Bip9Deployment {
    bit: 7,
    start_time: 1_545_782_400,
    timeout: 1_577_318_400,
};
pub const DEPLOYMENT_HIVE_1_1: Bip9Deployment = Bip9Deployment {
    bit: 9,
    start_time: 1_568_937_600,
    timeout: 1_600_560_000,
};
pub const DEPLOYMENT_MINOTAURX: Bip9Deployment = Bip9Deployment {
    bit: 7,
    start_time: 1_631_793_600,
    timeout: 1_631_793_600 + 31_536_000,
};

/// Checkpoints (hauteur, hash big-endian) copiés de chainparams.cpp.
pub const CHECKPOINTS: &[(u32, &str)] = &[
    (
        1500,
        "841a2965955dd288cfa707a755d05a54e45f8bd476835ec9af4402a2b59a2967",
    ),
    (
        4032,
        "9ce90e427198fc0ef05e5905ce3503725b80e26afd35a987965fd7e3d9cf0846",
    ),
    (
        8064,
        "eb984353fc5190f210651f150c40b8a4bab9eeeff0b729fcb3987da694430d70",
    ),
    (
        16128,
        "602edf1859b7f9a6af809f1d9b0e6cb66fdc1d4d9dcd7a4bec03e12a1ccd153d",
    ),
    (
        23420,
        "d80fdf9ca81afd0bd2b2a90ac3a9fe547da58f2530ec874e978fce0b5101b507",
    ),
    (
        50000,
        "69dc37eb029b68f075a5012dcc0419c127672adb4f3a32882b2b3e71d07a20a6",
    ),
    (
        80000,
        "4fcb7c02f676a300503f49c764a89955a8f920b46a8cbecb4867182ecdb2e90a",
    ),
    (
        120000,
        "bd9d26924f05f6daa7f0155f32828ec89e8e29cee9e7121b026a7a3552ac6131",
    ),
    (
        161500,
        "dbe89880474f4bb4f75c227c77ba1cdc024991123b28b8418dbbf7798471ff43",
    ),
    (
        179620,
        "2ad9c65c990ac00426d18e446e0fd7be2ffa69e9a7dcb28358a50b2b78b9f709",
    ),
    (
        240000,
        "7140d1c4b4c2157ca217ee7636f24c9c73db39c4590c4e6eab2e3ea1555088aa",
    ),
    (
        383640,
        "2b6809f094a9215bafc65eb3f110a35127a34be94b7d0590a096c3f126c6f364",
    ),
    (
        409004,
        "487518d663d9f1fa08611d9395ad74d982b667fbdc0e77e9cf39b4f1355908a3",
    ),
    (
        456000,
        "bf34f71cc6366cd487930d06be22f897e34ca6a40501ac7d401be32456372004",
    ),
    (
        638902,
        "15238656e8ec63d28de29a8c75fcf3a5819afc953dcd9cc45cecc53baec74f38",
    ),
    (
        721000,
        "198a7b4de1df9478e2463bd99d75b714eab235a2e63e741641dc8a759a9840e5",
    ),
    (
        1371112,
        "00000000de1e4e93317241177b5f1d72fc151c6e76815e9b0be4961dfd309d60",
    ),
    (
        1695238,
        "00000000000000238fc08340331e2735a64ac2baccdc3db0984ef65c08f658b2",
    ),
    (
        1718000,
        "0000000000000059b656b7601a20df80912e6ab8bf83c63e221cdf460adebe7b",
    ),
    (
        2500000,
        "000000000000000ac539d58f1df2a1e8e72b5d3cc43355aed7aa19056e35a5e6",
    ),
];

// --- Récompense et limites (consensus.h, chainparams.cpp, validation.cpp) -------------
pub const COINBASE_MATURITY: u32 = 100;
pub const SUBSIDY_HALVING_INTERVAL: u32 = 840_000;
/// Montée progressive de la récompense après le fork.
pub const SLOW_START_BLOCKS: i64 = 2000;
/// Premine émis dans le premier bloc post-fork (en LCC, avant COIN * COIN_SCALE).
pub const PREMINE_AMOUNT: i64 = 550_000;
pub const TOTAL_MONEY_SUPPLY_HEIGHT: u32 = 6_215_968;
pub const BIP34_HEIGHT: u32 = 710_000;
pub const BIP66_HEIGHT: u32 = 811_879;
pub const BIP65_HEIGHT: u32 = 918_684;
/// Script de sortie du premine au bloc `LAST_SCRYPT_BLOCK + 1` (hex).
pub const PREMINE_OUTPUT_SCRIPT: [u8; 25] = [
    0x76, 0xa9, 0x14, 0xc9, 0xf3, 0x30, 0x55, 0x56, 0x96, 0x3e, 0x29, 0x76, 0xcc, 0xf3, 0x34, 0x8b,
    0x89, 0xa6, 0xcc, 0x73, 0x6b, 0x6a, 0x4e, 0x88, 0xac,
];
/// Hauteur jusqu'à laquelle on ne revérifie pas les scripts (dernier checkpoint, principe d'assumevalid).
pub const ASSUME_VALID_HEIGHT: u32 = 2_500_000;
/// Taille maximale d'un script de sortie dépensable (script.h).
pub const MAX_SCRIPT_SIZE: usize = 10_000;
pub const WITNESS_SCALE_FACTOR: usize = 4;
pub const MAX_BLOCK_WEIGHT: usize = 4_000_000;
pub const MAX_BLOCK_SIGOPS_COST: i64 = 80_000;
pub const LOCKTIME_THRESHOLD: u32 = 500_000_000;
pub const SEQUENCE_LOCKTIME_DISABLE_FLAG: u32 = 1 << 31;
pub const SEQUENCE_LOCKTIME_TYPE_FLAG: u32 = 1 << 22;
pub const SEQUENCE_LOCKTIME_MASK: u32 = 0x0000_ffff;
pub const SEQUENCE_LOCKTIME_GRANULARITY: u32 = 9;

/// Récompense de base d'un bloc (`GetBlockSubsidy`), hors frais et hors ajustement MinotaurX.
pub fn block_subsidy(height: u32) -> i64 {
    if height == LAST_SCRYPT_BLOCK + 1 {
        return PREMINE_AMOUNT * COIN * COIN_SCALE;
    }
    let halvings = height / SUBSIDY_HALVING_INTERVAL;
    if halvings >= 64 || height >= TOTAL_MONEY_SUPPLY_HEIGHT {
        return 0;
    }
    let mut subsidy: i64 = 50 * COIN * COIN_SCALE;
    subsidy >>= halvings;
    let since_fork = height as i64 - LAST_SCRYPT_BLOCK as i64;
    if since_fork > 0 && since_fork < SLOW_START_BLOCKS {
        subsidy = since_fork * (subsidy / SLOW_START_BLOCKS);
    }
    subsidy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsidy_schedule() {
        assert_eq!(block_subsidy(1), 5_000_000_000);
        assert_eq!(block_subsidy(839_999), 5_000_000_000);
        assert_eq!(block_subsidy(840_000), 2_500_000_000);
        assert_eq!(
            block_subsidy(LAST_SCRYPT_BLOCK + 1),
            550_000 * COIN * COIN_SCALE
        );
        // 2e bloc post-fork : 2 * (2,5e9 / 2000), en deuxième période de halving
        assert_eq!(block_subsidy(LAST_SCRYPT_BLOCK + 2), 2_500_000);
        assert_eq!(block_subsidy(TOTAL_MONEY_SUPPLY_HEIGHT), 0);
    }
}
