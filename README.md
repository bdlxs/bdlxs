<img src="gui/assets/bdlxs.png" alt="BDLXS logo" width="96">

# BDLXS (BXL)

A small SHA-256d coin you can mine at home with a Bitaxe. Node, solo Stratum server and command-line wallet in Rust,
in a single program (`monnaie`), plus a desktop wallet.

[Website](https://bdl-pool.com) · [About](https://bdl-pool.com/coin) · [Whitepaper](https://bdl-pool.com/whitepaper) · [X](https://x.com/bdlxscoin) · [contact@bdl-pool.com](mailto:contact@bdl-pool.com) ·
[Français](README.fr.md)

> BXL is worth nothing and nothing guarantees it ever will be. Do not put money into it.
> See the [threat model](docs/THREAT_MODEL.md)
> and [security analysis](docs/SECURITY_ANALYSIS.md) for network risks.

> **Origin**: genesis mined on 22 December 2026 at 12:19 Paris time. The creator mined alone until the network opened.
> No coins were created before the genesis: a block's coinbase cannot exceed the reward plus the fees.

## Get started

**[Download the wallet](https://github.com/bdlxs/bdlxs/releases/latest)** for Linux or Windows (the Windows version is
experimental). It already includes a node and can run your own pool.

Rather not download anything? The **[online wallet](https://bdl-pool.com/wallet)** runs in your browser and keeps your
keys there. A web page is less safe than an installed program: use it for small amounts.

- [Getting started](docs/GETTING-STARTED.md): wallet, node, mining
- [Run a pool](docs/RUN-A-POOL.md): at home or for everyone

## BDL pool

[bdl-pool.com](https://bdl-pool.com) is the pool I run. It mines BXL and other SHA-256 coins: BTC, BCH, BSV, FB, DGB, XEC,
BCH2 and PPC. Pick a name on the site, save your addresses once, and it can move your miner to the coin that pays best.
The block pays your address directly. SOLO, PPLNS or PROP, 2% fee.

| | |
|---|---|
| Server | `mine.bdl-pool.com:22045` |
| Username | `name.worker` |
| Password | `x` |

## Documents

[Changelog](CHANGELOG.md) · [Report a vulnerability](SECURITY.md)

Technical documents, in French for now: [Installing a node](docs/INSTALLER-UN-NOEUD.md) ·
[Home mining](docs/HOME_MINING.md) · [Exact consensus rules](docs/CONSENSUS_SPEC.md) ·
[Difficulty](docs/DIFFICULTY_ALGORITHM.md) · [Resistance to centralisation](docs/ASIC_RESISTANCE.md) ·
[Threat model](docs/THREAT_MODEL.md) · [Security analysis](docs/SECURITY_ANALYSIS.md) ·
[Benchmarks](docs/BENCHMARKS.md) · [Test networks](docs/TESTNET_PLAN.md) · [Activation](docs/ACTIVATION.md) ·
[Review guide](docs/RELECTURE.md) · [Roadmap](docs/ROADMAP.md)

The command-line program speaks English; set `BDLXS_LANG=fr` for French. Comments in the code are in French.

## Coin rules

**Every node, pool and wallet needs version 1.5.3 or later before block 10,300**, where the minimum SHA-256d difficulty
drops to 100,000. Older versions would end up on a different chain. **Processors can mine too from block 10,100**, with
RandomX: that already needs 1.5.1.

| | |
|---|---|
| Target block time | 60 seconds; longer at the minimum difficulty |
| Reward | 50 BXL, then 25 BXL from block 10,000; halved every 2,102,400 blocks |
| Minimum mainnet SHA-256d difficulty | 10 million from blocks 10,000 to 10,299, then 100,000 |
| Reward spendable after | 100 blocks |
| Final block | after 2 h, and 6 blocks on top from block 10,000 |
| Difficulty (ASERT) | 1 h half-life, fallback after 20 minutes |

- **PoW**: sha256d over the 80-byte header, like Bitcoin; plus RandomX from block 10,100.
- **Difficulty from block 2100**: ASERT, with a fallback when no block arrives; see the [exact rules](docs/CONSENSUS_SPEC.md).
- **Final blocks**: a final block can no longer be erased by a chain published late.
- **Difficulty up to block 2099**: LWMA-1 adjusted every block, 60-block window, solve times capped at 6 × 60 s.
  Starting difficulty 13,970 (~1 TH/s for one block a minute) for the first 60 blocks; floor: difficulty 1
  (`0x1d00ffff`).
- **Block version**: the top 3 bits are `001` (`version & 0xE0000000 == 0x20000000`); bits 13 to 28 are free for
  version rolling (the BM1370 mines at full speed). No versionbits deployment.
- **Reward**: 25 BXL from block 10,000, halved every 2,102,400 blocks, 8 decimals. Total supply ≈ 105.37 million BXL. No premine; the genesis output is an `OP_RETURN` and cannot be spent.
- **Soft forks**: BIP34, BIP65, BIP66, BIP68/112/113 and segwit v0 active from genesis.
- **Timestamps from block 2100**: after the previous block, at most 2 minutes in the future. Before: after the median
  of the last 11 blocks, at most 10 minutes in the future.
- **Addresses**: bech32 `bxl1q…` (P2WPKH, default); base58 `N…` (P2PKH) and `W…` (P2SH) accepted.

### Genesis

| | |
|---|---|
| Message | `Euronews 22/12/2026 L'Europe durcit le ton face à la Chine, mais est-elle prête à en payer le prix ?` |
| Time (Unix) | 1797938362 |
| Nonce | 2161818382 |
| Merkle root | `0fd032f1886ecde96b8445b13c091f4dc1a1dab9a24440c285abd165aba6f858` |
| Hash | `00000000bc5af3eaeb3645bd8112dfcd58c3b6ef57817a5adf18a9829cdd267e` |

To reproduce it: `monnaie --mine-genesis --main --time 1797938362 --message "<message>"`.

### Main network

| | |
|---|---|
| Magic | `b3 7a e1 5d` |
| P2P port | 39735 |
| RPC port (127.0.0.1 only) | 39736 |
| Stratum port | 39737 |

## Build

CMake and a C++ compiler are needed for RandomX.

```sh
cargo build --release
cargo test --release
python3 tests/e2e_regtest.py   # end-to-end regtest: prints "TOUT OK" (all good)
python3 tests/e2e_p2p.py       # three nodes, transaction, reorganisation: "TOUT OK"
```

## Wallet

The file is `<datadir>/wallet.json` (`monnaie-data/wallet.json` by default), with permissions 600.

```sh
./target/release/monnaie wallet new        # create the wallet and 100 spare keys
./target/release/monnaie wallet address    # new bxl1q… address
./target/release/monnaie wallet balance    # available / maturing (node running)
./target/release/monnaie wallet send ADDRESS 1.5
```

The fee is the node's minimum, normally 1 unit (0.00000001 BXL) per vB, and rises by itself when the queue is full.
`--fee-rate N` sets it to N units per vB. A payment that drops out of the queue goes back in until it is confirmed (14 days
at most): do not send it again right away, or it could go out twice.

**Back up `wallet.json` right after `wallet new`**: the copy covers the first 100 addresses and change outputs. The
wallet talks to the node's local RPC; keep them on the same machine.

### Password

```sh
./target/release/monnaie wallet password    # set it, or change it
```

- It is asked for every payment. The balance, addresses and mining do not need it.
- **If you forget it, nobody can recover it: the coins are lost.**
- Make a new backup after setting or changing it. Earlier ones hold the old keys unprotected (or with the old
  password): anyone who has one can still take the coins of addresses already given out. To be safe from that too, send
  those coins to a new address and mine to a new address.
- Private keys are encrypted with XChaCha20-Poly1305, using a key derived from the password with Argon2id (256 MiB).
  Spyware present while you type it can steal it.
- Public keys and addresses stay readable, and a change to the file is only noticed the next time the password is typed.
  Someone who can already write to this folder could slip in their own address: before receiving a large amount, type
  your password once (a small payment).
- Deleting an old `wallet.json` does not guarantee it is gone from the disk.
- A version of the program from before passwords cannot read this file, and leaves it alone.

### 24 words

```sh
./target/release/monnaie wallet words      # create the 24 words, or show them again
./target/release/monnaie wallet move       # move old coins under their protection
./target/release/monnaie wallet restore    # rebuild a wallet from 24 words
```

- A password is needed first. Write the words on paper, in order: **anyone who has them can take your coins**, and they
  are enough to recover them without any file, even if the password is forgotten.
- In a wallet already in use, they only cover addresses created afterwards. `wallet move` moves the coins of the older
  ones; give your miners the new address. **Keep a backup of the file anyway**: a payment can still arrive at an old
  address.
- `restore` needs an up-to-date node connected to others, and never overwrites a wallet. It searches 5,000 addresses past
  the last one that still holds coins; `wallet search` goes up to 50,000. It does not recover the list of past payments,
  and may hand out as new an address already given but empty.
- On the command line, the words are cleared from the screen after Enter, but not after Ctrl+C: close the terminal then.
- Bitcoin standards: BIP39 (English list, no extra word), BIP32 and BIP84, path `m/84'/4347980'/0'/0/n`. The number
  4347980 ("BXL") is not registered in SLIP-0044. Restore also searches `m/84'/4347980'/0'/1/n` for change from other wallets.
- A version of the program from before the 24 words cannot read this file, and leaves it alone.

### Desktop wallet

The `gui/` folder holds a window to see the balance, receive (with a QR code), send and back up. It is written in Rust
with egui; its layout and icons come from Bitcoin Core (licences in `gui/assets`), without its code.

```sh
cd gui && cargo build --release
./target/release/bdlxs-wallet --datadir FOLDER    # folder of wallet.json, ~/.bdlxs by default
```

- If no node runs on the machine, it starts its own, connected to the network. `--node` forces this; `--rpc IP:PORT`
  points to a specific node, and then never starts one.
- The "Mining" tab opens a solo pool on port 39737, only with the window's own node.
- English or French, chosen in "Settings".
- It uses the same `wallet.json` as the command line. Its payment log is in `wallet-gui.json`, next to it.
- Both can be used at once: if the other changed the wallet meanwhile, nothing is overwritten and you try again.
- One payment takes at most about 1,470 coins (mining rewards, for example). Beyond that, the program tells you how much
  can be sent at once.
- Fees are shown before sending, and nothing leaves without confirmation.
- Automatic copy: another computer can copy `wallet.json` regularly, then write a file named `copie-ailleurs` in the same
  folder with the double SHA-256 of its copy (hex, reversed like a txid). The window then counts the backup as done.
- The node keeps no history: the window shows coins present now and payments made from it, not older activity.

## Run a node

```sh
./target/release/monnaie --node --peer node.bdl-pool.com:29650 --trusted-block HEIGHT:HASH
```

`--trusted-block`, recommended on first start, is a recent block given by someone you trust: a new node can then not be
fooled by a false chain.

The node downloads and checks all headers and blocks, then follows the chain with the most cumulative work that contains
its final blocks. `--peer` can be repeated; addresses learned from other nodes are kept in `<datadir>/peers.dat`, banned
IP addresses (24 h) in `banned.dat`. Without any peer or `--listen`, the node mines a chain of its own.

Add `--stratum PC_IP:39737` to mine: work is only handed out when the node is on the best known chain. With `--peer`, it
first waits for a peer to answer: without limit if the node is new (it would otherwise start a separate chain), 10
minutes at most if it already has blocks. Without `--peer`, it waits one minute at most if `peers.dat` holds addresses.
After that, losing its peers does not stop mining.

The RPC only listens on 127.0.0.1. Other options: `--datadir`, `--min-diff N` (256 by default, the BM1370's floor),
`--testnet` for the test network, `--regtest` for trials on a single machine.

**Keep the clock right (NTP)**: a block dated more than 2 minutes in the future is rejected, and the node never adjusts
its time from the network.

## Open your node

```sh
./target/release/monnaie --node --listen 0.0.0.0:39735 --peer node.bdl-pool.com:29650
```

To be reachable from the Internet, forward **TCP port 39735** in your router to the PC and allow it in the firewall.
**Never 39736 (RPC).** An open node shows its public IP address to other nodes. Limits: 32 inbound peers
(`--max-inbound N`), 4 per IP address (per /64 in IPv6), 8 outbound.

### Without showing your address

```sh
./target/release/monnaie --node --only-peers --relay-listen 127.0.0.1:39745
```

A relay (small rented server, tunnel service) receives visitors and passes them to this port. The node treats them all as
strangers, and `--only-peers`, required here, stops it from calling learned addresses, which would reveal its own. The
relay itself knows your address. Do not give this port to another program, and do not point the relay at the `--listen`
port: its visitors would pass for machines of your home. Do not give this node the address of its own relay with `--peer`
either.

### Public solo pool and explorer

```sh
./target/release/monnaie --node --stratum PC_IP:39737 --stratum-relay 127.0.0.1:39747
./target/release/monnaie web 127.0.0.1:39750 pool.example:PORT
```

The Stratum port can be opened to the Internet, directly or through a relay with `--stratum-relay`. Each miner receives
the whole reward of its blocks, straight to its address: the pool holds nobody's money. Everything is explained in
[Run a pool](docs/RUN-A-POOL.md).

`monnaie web` shows the network, miners and blocks, and serves the online wallet. It is a separate program with no access
to your own wallet; online wallets live in the browsers of their owners. `site/outils/portefeuille.sh` rebuilds the
browser module from `web-wallet/`. The
same figures as JSON: `/api/v1/status`, `/api/v1/blocks[/HEIGHT]`, `/api/v1/block/HEIGHT_OR_HASH`,
`/api/v1/miner/ADDRESS`.

## Query the node (RPC)

```sh
curl -s http://127.0.0.1:39736 -d '{"id":1,"method":"getpeerinfo","params":[]}'
```

- `getblockchaininfo`, `getblockcount`, `getbestblockhash`: chain state
- `getconnectioncount`, `getpeerinfo`: connected peers, with the field names of Bitcoin Core (`addr`, `inbound`,
  `conntime`, `bytesrecv`, `bytessent`, `version`, `subver`, `startingheight`, `synced_headers`, `synced_blocks`)
- `uptime`: seconds since the node started
- `getmempoolinfo`: waiting transactions
- `gettransaction TXID`: one transaction of the chain, or waiting
- `getblocktemplate`, `submitblock`: mining
- `generate [N, ADDRESS]`: mine N blocks on the CPU, with `--regtest` only

### ZeroMQ block notifications

Add `--zmqpubhashblock tcp://127.0.0.1:28332` to publish changes to the active chain tip.
Use a literal IPv4 address or bracketed IPv6 address and a nonzero port. Subscribe to
`hashblock`. Each message has three frames: the topic, the 32-byte block hash
in display order, and a 4-byte little-endian sequence starting at zero. Slow subscribers may
miss messages. Call `getzmqnotifications` for the address and queue limit (1,000 per subscriber).
The RPC returns `[]` when publication is disabled (the default).

Bind to `127.0.0.1` or use a private network because the connection has no password or encryption.

## Bitaxe settings (AxeOS)

- URL: `PC_IP`, port `39737` (Stratum TCP, no TLS)
- User: `<your bxl1q… address>.bitaxe`; each block's reward goes to that address
- Password: `x` (ignored)

## Licence

[MIT](LICENSE). The examples in `tests/data` come from Bitcoin Core and Bitcoin Cash Node, also under the MIT licence.
