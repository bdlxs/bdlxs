#!/usr/bin/env python3
"""Passage à un bloc toutes les 7 heures, et protection des blocs définitifs, sur de vrais nœuds regtest."""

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
            assert 400 < first / before < 506, (before, first)
            assert after / first < 1.21, (first, after)
            print(f"OK  bloc {SLOW} : {first / before:.1f} fois plus dur que le précédent, puis {after / first:.2f}")
            wait("b suit a", lambda: height(b) == SLOW + 15)
            print("OK  un deuxième nœud suit le passage")
            tip, coins = SLOW + 15, a.wallet("balance")
            # Récompenses vieilles d'au moins 10 blocs au prochain : jusqu'au bloc SLOW + 6.
            assert f"{50 * (SLOW - 1) + 21_000 * 7}" in coins.splitlines()[0].replace(" ", ""), coins
            a.wallet("send", a.wallet("address"), "100000")  # plus que tout ce qui date d'avant
            rpc(a.rpc_port, "generate", [1, a.wallet("address")])
            wait("b accepte la dépense", lambda: height(b) == tip + 1)
            assert len(rpc(b.rpc_port, "getblock", [str(tip + 1)])["txs"]) == 2
            print("OK  une récompense se dépense après 10 blocs")
            a.stop()
            a.start()
            assert height(a) == SLOW + 16
            print("OK  données relues après redémarrage")
            # Un délai de 3 s au lieu de 2 h : seuls les blocs qui en ont 6 au-dessus sont figés.
            for n in (a, b):
                n.stop()
            e2e_p2p.ASERT += ["--max-split", "3"]
            a.start()
            b.start([a])
            final = rpc(a.rpc_port, "getblockhash", [SLOW + 10])
            wait("bloc définitif", lambda: a.rpc("getchains")["final"] == final)
            time.sleep(5)
            assert a.rpc("getchains")["final"] == final
            net = a.rpc("getnetworkstats")
            assert net["final_height"] == SLOW + 10 and net["reward"] == 21_000 * 10**8, net
            print("OK  les 6 derniers blocs ne sont jamais figés, 21 000 BXL par bloc")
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
