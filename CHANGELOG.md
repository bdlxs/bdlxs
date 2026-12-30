# Changelog

[Français](CHANGELOG.fr.md)

## 1.5.6

Optional update if you already run 1.5.3 or later: the rules of the coin do not change. On an older version, update
before block 10,300 (see 1.5.3).

- Wallet: the coins that another wallet with the same 24 words (Stack Wallet, for example) keeps on its change
  addresses are now found, shown and can be sent. In the app, for a wallet that is already open: Settings, My 24 words,
  Search further. In the web wallet, restore it again with its words.

## 1.5.5

Optional update if you already run 1.5.3 or 1.5.4: the rules of the coin do not change. On an older version, update
before block 10,300 (see 1.5.3).

- `monnaie --version` (or `-V`): prints the version and exits.

## 1.5.4

Optional update if you already run 1.5.3: the rules of the coin do not change. On an older version, update before
block 10,300 (see 1.5.3).

- `--zmqpubhashblock tcp://IP:PORT`: the node tells pool software about each new block at once, over ZeroMQ, with the
  option name and the `hashblock` format of Bitcoin Core. Off by default.
- `getzmqnotifications`: shows whether it is on.

## 1.5.3

**Every mainnet node must upgrade to 1.5.3 before block 10,300.** This release relaxes the SHA-256d difficulty
rule. When a block uses a target above the old limit, older nodes reject it and the chain splits.

- From block 10,300 on mainnet, the minimum SHA-256d difficulty drops from about 10,000,000 to about 100,000
  (`1b00a7c5`), including during rescue.
- When few miners are present and difficulty falls, less SHA-256d work is needed to attack the chain.
- Explorer: a page for each transaction, and `gettransaction TXID`.
- Website: a Swap tab.

## 1.5.2

Optional update: the rules of the coin do not change. 1.5.1 keeps following the network.

- `getpeerinfo`: traffic, connection time, version and height of each peer, with the field names of Bitcoin Core, so
  that its monitoring tools can show them. `addr` and `inbound` are unchanged.
- `uptime`: seconds since the node started.
- The node tells its real version to its peers. Older ones all say `0.2.0`.

## 1.5.1

**Required update, before block 10,100 (around 1 January 2027).** RandomX starts at block 10,100 instead of 11,000. This
replaces 1.5.0: a node, pool or wallet still on 1.5.0 or older will stop following the network at that block.

- Same rules as 1.5.0 otherwise: see below, reading 10,100 instead of 11,000.
- `--cpu-stratum`: miners coming through a local relay are welcome, one that finds nothing for ten minutes leaves its
  place, and miners are told at once when RandomX has not started.
- Each mining port has its own optional 2% fee: `BDL_CPU_FEE_ADDRESS` for processors, `BDL_POOL_FEE_ADDRESS` for SHA-256d.
- `getsupply`: the coins that really exist, counted from the unspent outputs. The website publishes them at
  `/api/v1/supply`, `/api/v1/supply/total`, `/api/v1/supply/circulating` and `/api/v1/supply/max`.
- `getnetworkstats`: `supply` is now this real count instead of the scheduled one.
- Website: a page about the coin, at `/coin`.

## 1.5.0

**Required update, before block 11,000.** Nodes, pools and wallets with an older version will stop following the network
there. Block 10,000 still needs 1.4.0 or later.

- From block 11,000, ordinary processors can mine BXL with RandomX, next to SHA-256d. Never two RandomX blocks in a row,
  same reward, separate difficulty. SHA-256d difficulty and miners (Bitaxe and others) are unaffected.
- There can be up to twice as many blocks, and coins, per day.
- A node uses about 260 MiB more memory once RandomX blocks exist. Final blocks: 12 blocks on top instead of 6.
- `--cpu-stratum IP:PORT` opens a solo mining port for XMRig. The explorer shows the algorithm of each block.
- Building from source now needs CMake and a C++ compiler.
- The public starting node is now `node.bdl-pool.com:29650`; the desktop wallet knows it.

## 1.4.0

**Required update, before block 10,000 (around 29 December 2026).** The coin rules change at that block. Nodes, pools
and wallets with an older version will stop following the network there.

- 25 BXL per block instead of 50. Later halvings keep their heights: 12.5 BXL at block 2,102,400. Maximum supply: just
  under 105,370,000 BXL.
- Difficulty of at least 10 million, even in the fallback. Above that it follows the miners and aims at one block a
  minute. At the minimum, blocks are slower: about 10 minutes with 70 TH/s, 12 hours with 1 TH/s.
- Final blocks: 2 h and 6 blocks on top.

## 1.3.0

- The switch to one block every 7 hours (planned at block 23,000) is **cancelled**: one block a minute and 50 BXL remain the rule. **Upgrade before block 23,000**, or your node will end up on a separate chain.

## 1.2.0

**Required update, before block 23,000 (around 7 January 2027).** The coin rules change at that block. Nodes and
wallets with an older version will stop following the network there.

- One block about every 7 hours instead of every minute. Difficulty rises about 420 times, to around 10 million with
  today's miners, then keeps following them.
- 21,000 BXL per block instead of 50: the same amount per day. Halving dates and the maximum supply do not change.
- A mining reward can be spent after 10 blocks (about 3 days) instead of 100.
- Final blocks: 2 h and 6 blocks on top, so about 2 days.
- Payments get slower: they wait for the next block, 7 hours on average and sometimes more than a day.
- Website: a block's reward comes from the node, and long times are shown in minutes or hours.
- A payment waiting in the node is sent again for 14 days instead of 48 h.

## 1.1.2

- Desktop wallet: the public starting node has a new address, `pool.bdl-pool.com:53933`. A new 1.1.1 wallet cannot find
  the network on its own: the old address has been down since 24 December.
- 51% attack: wallets now show which coins are not final yet (about 2 h) and can still be undone. The site shows the
  last final block, and a warning for 24 h when 10 blocks or more are replaced at once. No consensus rule changes.
- `--rpc-listen` only accepts this machine: node commands have no password and are never opened to others.
- Online wallet, in `monnaie web` (`/wallet`): create, restore, receive and send from a browser. Keys, words and
  password stay in the browser. It uses the same code, 24 words and file as the desktop wallet.
- Website: license, legal notice, privacy and contact.

Consensus rules are unchanged: a 1.0.0 node keeps working.

## 1.1.1

- Wallet window: English by default, whatever the computer's language. French stays available in "Settings".
- Command-line program (`monnaie`): messages and node log in English. `BDLXS_LANG=fr` brings French back.
- README, changelog and website in English by default.

Consensus rules are unchanged: a 1.0.0 node keeps working.

## 1.1.0

- Desktop wallet: it includes its own node, like Bitcoin Core. If a node already runs on the computer, it uses that one.
  `--rpc` alone points to a specific node and never starts one.
- Ready-to-run programs for Linux and Windows. The Windows one is experimental: it has only run under Wine.
- Window in French or English, chosen in "Settings".
- "Mining" tab: opens a solo pool on this computer, for your own miners.
- The `--stratum` port can be opened to the Internet: visitors have counted places and limits.
- Website: downloads, launch announcement, whitepaper as PDF, and the same pages under `/bdlxs`.
- English guides: `docs/GETTING-STARTED.md` and `docs/RUN-A-POOL.md`.

Consensus rules are unchanged: a 1.0.0 node keeps working.

## 1.0.1

- Desktop wallet: "Move them" no longer creates a new address each time; empty addresses are hidden, and each address
  shows what it holds.
- Website: each block's status as a progress bar (maturing, mature, orphaned), instead of the number of transactions.
- Website: an old file kept by the browser no longer shifts the columns after an update.

Consensus rules are unchanged: a 1.0.0 node keeps working.

## 1.0.0

First public version. **Experimental: BXL is worth nothing, and no human expert has reviewed this code yet.**

- Full node, solo mining server (Stratum V1) and command-line wallet, in one program.
- Desktop wallet with a password, laid out like Bitcoin Core.
- 24 words to write on paper (BIP39), to recover coins without a file.
- At block 2100: new difficulty (ASERT with a fallback), so the chain does not stall after a big farm leaves.
- A block known for 2 h becomes final on a well-connected node.
- `--trusted-block`, and a warning when a new node sees two chains that contradict each other.
- `--relay-listen` and `--only-peers`: be reachable through a relay without showing your address.
- `--stratum-relay`: mining port for a public solo pool; `monnaie web`: website of the pool and the coin, with a block
  explorer, in French and English, light or dark.
- `--testnet`: worthless test network.

An older node stops at block 2100: it has to be updated.
