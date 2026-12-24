#!/usr/bin/env python3
"""Passage à un bloc toutes les 10 minutes, sur de vrais nœuds regtest."""

import subprocess
import sys
import tempfile
import time

import e2e_p2p
from e2e_p2p import BIN, Node, rpc

SLOW = 70


def options(slow):
    e2e_p2p.ASERT[:] = ["--asert-height", "50"] + (["--slow-height", str(slow)] if slow else [])


def difficulty(n, h):
    return rpc(n.rpc_port, "getblock", [str(h)])["difficulty"]


def wait(what, ok):
    for _ in range(200):
        if ok():
            return
        time.sleep(0.1)
    sys.exit(f"trop long : {what}")


def height(n):
    return rpc(n.rpc_port, "getblockcount")


def main():
    for args in (["--slow-height", "70"], ["--regtest", "--slow-height", "70"],
                 ["--regtest", "--asert-height", "70", "--slow-height", "70"],
                 ["--testnet", "--slow-height", "70"]):
        r = subprocess.run([BIN, "--node", *args, "--datadir", "/nonexistent"], capture_output=True, text=True, timeout=10)
        assert r.returncode == 1 and "--slow-height" in r.stderr, (args, r)
    print("OK  option refusée hors regtest, et sans ASERT avant")
    with tempfile.TemporaryDirectory() as tmp:
        nodes = []
        try:
            options(SLOW)
            a, b = Node("a", tmp), Node("b", tmp)
            nodes += [a, b]
            a.start()
            b.start([a])
            a.wallet("new")
            rpc(a.rpc_port, "generate", [SLOW + 15, a.wallet("address")])
            before, first, after = (difficulty(a, h) for h in (SLOW - 1, SLOW, SLOW + 1))
            # 1,2 : hausse permise d'un bloc au suivant, en plus du changement de rythme.
            assert 9.5 < first / before < 12.1, (before, first)
            assert after / first < 1.21, (first, after)
            print(f"OK  bloc {SLOW} : {first / before:.1f} fois plus dur que le précédent, puis {after / first:.2f}")
            wait("b suit a", lambda: height(b) == SLOW + 15)
            print("OK  un deuxième nœud suit le passage")
            a.stop()
            a.start()
            assert height(a) == SLOW + 15
            print("OK  données relues après redémarrage")
            options(None)
            old = Node("ancien", tmp)
            nodes.append(old)
            old.start([a, b])
            wait("l'ancien nœud refuse la chaîne", lambda: any("bad-diffbits" in x for x in old.log))
            time.sleep(2)
            assert height(old) < SLOW
            print("OK  un nœud pas mis à jour refuse la nouvelle chaîne et reste à part")
        finally:
            for n in nodes:
                n.stop()


if __name__ == "__main__":
    main()
