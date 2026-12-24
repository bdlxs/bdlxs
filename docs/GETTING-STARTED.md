# Getting started with BDLXS (BXL)

One program gives you a wallet and a full node. BDLXS is a young, experimental coin: BXL is worth nothing today,
and nobody promises that will change.

## 1. Download

From the [latest release](https://github.com/bdlxs/bdlxs/releases/latest):

- **Windows 10 or 11 (64-bit), experimental:** `bdlxs-wallet-windows.exe`. So far only tested with Wine, not on a real
  Windows PC.
- **Linux (64-bit PC):** `bdlxs-wallet-linux.tar.gz`. Extract it and open `bdlxs-wallet`.

The program is not signed, so Windows may say it does not recognise it. Check the file before running it: its SHA-256
must match the line in `SHA256SUMS` on the release page.

```powershell
Get-FileHash bdlxs-wallet-windows.exe
```

```sh
sha256sum bdlxs-wallet-linux.tar.gz
```

You can also [build it yourself](#build-from-source).

## 2. Create your wallet

1. Open the program. It connects to the network and downloads the chain. The bar at the bottom shows progress.
2. Click **Create a wallet**.
3. Click **Set a password**, and write the password on paper.
4. Click **Create my 24 words**, and write them on paper, in order.

Anyone who sees the 24 words can take your coins. If you lose the words and have no backup file with its password,
nobody can recover them. We will never ask for them.

The language can be changed in **Settings**.

## 3. Mine

In **Receive**, create an address and copy it. In your miner (a Bitaxe, for example):

| | |
|---|---|
| Server | `pool.bdl-pool.com` |
| Port | `53933` |
| Username | `YOUR_BXL_ADDRESS.bitaxe` |
| Password | `x` |

The pool is solo and takes no fee: whoever finds a block gets the whole reward, spendable 100 blocks later (10 blocks from block 23,000). A small
machine may wait a very long time. To mine without depending on anyone, [run your own pool](RUN-A-POOL.md).

## Your node

While the window is open, you run a full node: it checks every block itself. It stops when you close the window. Your
IP address is visible to the nodes you connect to.

To help the network more, leave a node running all the time and let others reach it. The `monnaie` program, in
`bdlxs-node-linux.tar.gz` on the release page (`bdlxs-node-windows.exe` for Windows), does this without a window:

```sh
./monnaie --node --listen 0.0.0.0:39735 --peer pool.bdl-pool.com:53933
```

Then forward TCP port **39735** in your router to that computer. **Never forward port 39736**: it controls the node.

Without `--listen`, the node works the same but only makes outgoing connections. Always keep `--peer` the first time:
a node with no peer at all mines a chain of its own.

If a node already runs on the computer, the wallet uses it and does not start another.

## Where things are

Everything is in the `.bdlxs` folder of your user account (`C:\Users\YOU\.bdlxs` on Windows). `wallet.json` holds your
keys. The `monnaie` program uses `monnaie-data` in the current folder unless you give `--datadir`.

## Build from source

You need [Rust](https://rustup.rs) and a C compiler (`build-essential` on Debian and Ubuntu).

```sh
git clone https://github.com/bdlxs/bdlxs.git
cd bdlxs
cargo build --release                  # node: target/release/monnaie
cd gui && cargo build --release        # wallet: gui/target/release/bdlxs-wallet
```

## Problems

| Message | What to do |
|---|---|
| Connecting to the BDLXS network… | Wait a minute. Check that a firewall is not blocking the program. |
| Node stopped | Hover over the message to see why, then close and reopen the window. |
| This wallet is already open in another window | Close the other window first. |
| Blocks are refused | Set the computer's clock automatically: a block too far in the future is rejected. |
