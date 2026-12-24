#!/usr/bin/env python3
"""Nœud neuf face à une chaîne honnête et à une autre, plus lourde, avec de vrais nœuds en regtest :
il avertit et ne fige rien ; avec un bloc de confiance, il prend la bonne.

Lancer depuis la racine du dépôt après `cargo build --release` :
    python3 tests/e2e_newnode.py
"""
import shutil, subprocess, tempfile, time

import e2e_p2p
from e2e_p2p import BIN, Node, wait_for

DELAY = 4
e2e_p2p.ASERT += ["--max-split", str(DELAY)]


def mine(node, count):
    if not hasattr(node, "address"):
        node.wallet("new")
        node.address = node.wallet("address")
    return node.rpc("generate", [count, node.address])[-1]


def start(node, peers, *more):
    kept = e2e_p2p.ASERT[:]
    e2e_p2p.ASERT += more
    try:
        node.start(peers)
    finally:
        e2e_p2p.ASERT[:] = kept


def main():
    tmp = tempfile.mkdtemp(prefix="monnaie-newnode-")
    good, bad, fresh, careful = nodes = [Node(x, tmp) for x in ("good", "bad", "fresh", "careful")]
    try:
        good.start()
        bad.start()
        honest = mine(good, 12)
        heavy = mine(bad, 20)

        fresh.start([good, bad])
        wait_for("plus lourde suivie", lambda: fresh.rpc("getbestblockhash") == heavy, 15, nodes)
        wait_for("conflit signalé", lambda: fresh.rpc("getchains")["conflict"], 45, nodes)
        assert any("contradict each other" in l for l in fresh.log), fresh.log
        time.sleep(DELAY + 2)
        assert fresh.rpc("getchains")["final"] is None, "rien de définitif dans le doute"
        print("1. nœud neuf : conflit signalé, rien de définitif")

        fresh.choose(honest)
        wait_for("chaîne choisie", lambda: fresh.rpc("getbestblockhash") == honest, 15, nodes)
        assert fresh.rpc("getchains")["conflict"] is False
        print("2. choix à la main")

        start(careful, [good, bad], "--trusted-block", f"12:{honest}")
        wait_for("bonne chaîne", lambda: careful.rpc("getbestblockhash") == honest, 15, nodes)
        time.sleep(2)
        chains = careful.rpc("getchains")
        assert careful.rpc("getbestblockhash") == honest and not chains["conflict"], chains
        assert chains["final"] == honest and not chains["waiting_for_final"], chains
        print("3. bloc de confiance : bonne chaîne tout de suite")

        good.stop()
        for block, text in ((f"12:{heavy}", "trusted block"), ("12", "HEIGHT:HASH")):
            r = subprocess.run([BIN, "--node", "--regtest", "--datadir", good.dir, "--trusted-block",
                                block], capture_output=True, text=True, timeout=20)
            assert r.returncode and text in r.stderr, r.stderr
        print("4. bloc de confiance faux ou mal écrit : refus clair")
        print("TOUT OK")
    finally:
        for n in nodes:
            n.stop()
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
