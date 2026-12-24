#!/bin/sh
# Fabrique site/wallet.wasm depuis web-wallet. À relancer après chaque changement de web-wallet ou du
# portefeuille (src/wallet.rs, words.rs, walletlock.rs, tx.rs). Il faut la cible Rust
# wasm32-unknown-unknown et clang.
set -e
cd "$(dirname "$0")/../../web-wallet"
target=${CARGO_TARGET_DIR:-target}
# Les chemins de cette machine ne vont pas dans le fichier.
RUSTFLAGS="--remap-path-prefix=$HOME=/build" cargo build --release --target wasm32-unknown-unknown --target-dir "$target"
cp "$target/wasm32-unknown-unknown/release/web_wallet.wasm" ../site/wallet.wasm
chmod 644 ../site/wallet.wasm
