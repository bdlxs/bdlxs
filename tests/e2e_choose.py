#!/usr/bin/env python3
"""Choix à la main d'une chaîne plus légère, avec de vrais nœuds en regtest : `b` puis `d`, relié à
`b` seulement, quittent la chaîne lourde ; `d` redémarre ensuite face à la chaîne lourde sans perdre le
choix. Délai de 6 s au lieu de 2 h.

Lancer depuis la racine du dépôt après `cargo build --release` :
    python3 tests/e2e_choose.py
"""
import shutil, tempfile, time

from e2e_p2p import Node, same_tip, wait_for
from e2e_split import mine  # règle aussi le délai


def main():
    tmp = tempfile.mkdtemp(prefix="monnaie-choose-")
    l, h, b, d = nodes = [Node(x, tmp) for x in "lhbd"]
    tip = lambda n: n.rpc("getbestblockhash")
    knows = lambda n, x: any(c["hash"] == x for c in n.rpc("getchains")["chains"])
    try:
        l.start()
        h.start()
        light, heavy = mine(l, 5), mine(h, 9)
        b.start([h])
        d.start([b])
        wait_for("b et d sur la chaîne lourde", lambda: tip(b) == tip(d) == heavy, 10, nodes)
        for n in (b, d):
            wait_for("bloc définitif", lambda: n.rpc("getchains")["final"] == heavy, 20, nodes)
        b.stop()
        b.start([h, l])
        wait_for("d retrouve b", lambda: d.rpc("getconnectioncount") >= 1, 60, nodes)
        wait_for("b connaît la chaîne légère", lambda: knows(b, light), 20, nodes)
        heavy = mine(h, 1)
        wait_for("bloc ordinaire relayé", lambda: tip(b) == tip(d) == heavy, 15, nodes)

        b.rpc("choosechain", [light])
        wait_for("b sur la chaîne légère", lambda: tip(b) == light, 15, nodes)
        wait_for("d connaît la chaîne légère", lambda: knows(d, light), 15, nodes)
        l.stop()
        h.stop()
        d.rpc("choosechain", [light])
        wait_for("d sur la chaîne légère", lambda: tip(d) == light, 15, nodes)
        new = mine(d, 1)
        wait_for("b et d d'accord", lambda: tip(b) == new, 15, nodes)
        print("1. deux nœuds passent l'un après l'autre sur une chaîne plus légère")

        h.start()
        b.stop()
        d.stop()
        d.start([h])
        wait_for("d voit la chaîne lourde", lambda: knows(d, heavy), 20, nodes)
        time.sleep(1)
        assert tip(d) == new
        print("2. choix gardé au redémarrage, chaîne lourde toujours refusée")
        print("TOUT OK")
    finally:
        for n in nodes:
            n.stop()
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
