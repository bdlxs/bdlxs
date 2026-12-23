#!/usr/bin/env python3
"""Protection de 2 h (ici 6 s) et accidents, avec de vrais nœuds en regtest : données de la chaîne
effacées ou anciennes alors que `final` est gardé, puis arrêts brutaux (`kill -9`) pendant un choix de
chaîne à la main.

Lancer depuis la racine du dépôt après `cargo build --release` :
    python3 tests/e2e_restore.py
"""
import os, shutil, tempfile, threading, time

from e2e_p2p import Node, same_tip, wait_for
from e2e_split import mine  # règle aussi le délai

# Un choix prend quelques millisecondes : arrêts avant, pendant et après.
DELAYS = [0.001, 0.002, 0.003, 0.004, 0.005, 0.006, 0.008, 0.012, 0.03]
CHAIN = ["headers.dat", "utxo.redb", "blocks", "undo"]


def saved(node):
    with open(os.path.join(node.dir, "final")) as f:
        return dict(l.split()[:2] for l in f if l.startswith(("final ", "chosen ")))


def main():
    tmp = tempfile.mkdtemp(prefix="monnaie-restore-")
    l, k, h, b = nodes = [Node(x, tmp) for x in "lkhb"]
    tip = lambda n: n.rpc("getbestblockhash")
    knows = lambda n, x: any(c["hash"] == x for c in n.rpc("getchains")["chains"])

    def template():
        try:
            return b.rpc("getblocktemplate")["previousblockhash"]
        except RuntimeError:
            return None

    try:
        l.start()
        h.start()
        light, heavy = mine(l, 20), mine(h, 30)
        k.start([l])
        b.start([h])
        wait_for("l protège sa chaîne", lambda: l.rpc("getchains")["final"] == light, 20, nodes)
        wait_for("b suit h", lambda: same_tip(b, h), 20, nodes)
        wait_for("bloc définitif", lambda: b.rpc("getchains")["final"] == heavy, 20, nodes)
        b.stop()
        for name in CHAIN:
            p = os.path.join(b.dir, name)
            shutil.rmtree(p) if os.path.isdir(p) else os.remove(p)
        h.stop()  # `b` a gardé son adresse
        b.start()
        chains = b.rpc("getchains")
        assert chains["waiting_for_final"] and chains["final"] == heavy, chains
        assert template() is None, "pas de minage sans le bloc définitif"
        b.stop()
        b.start([l])  # seul un pair d'une autre chaîne est là
        wait_for("en-têtes de l", lambda: knows(b, light) or tip(b) == light, 20, nodes)
        assert template() is None
        b.stop()
        h.start()
        b.start([h, l])
        wait_for("b revient sur son bloc définitif", lambda: tip(b) == heavy, 30, nodes)
        wait_for("b peut miner", lambda: template() == heavy, 10, nodes)
        print("1. données effacées, `final` gardé : la chaîne est refaite, le minage reprend")

        kept = cut = 0
        for i, delay in enumerate(DELAYS):
            now = tip(b)
            want = light if now == heavy else heavy
            wait_for("autre chaîne connue", lambda: knows(b, want), 30, nodes)
            done = []

            def choose():
                try:
                    done.append(b.choose(want))
                except (AssertionError, OSError):
                    pass  # coupé

            t = threading.Thread(target=choose)
            t.start()
            time.sleep(delay)
            b.proc.kill()
            b.proc.wait()
            t.join()
            state = saved(b)
            chosen = want in state.values()
            assert chosen or not done, f"choix confirmé mais absent du disque : {state}"
            kept += chosen
            cut += chosen and not done
            end = want if chosen else now
            b.start([h, l])
            wait_for(f"essai {i} : reprise", lambda: tip(b) == template() == end, 40, nodes)
            time.sleep(1.5)
            assert tip(b) == end, f"essai {i} : la chaîne a encore changé"
        assert kept, "aucun choix n'a eu le temps d'être écrit : essai sans valeur"
        print(f"2. arrêt brutal pendant un choix : {len(DELAYS)} reprises correctes ; choix "
              f"écrit : {kept}, dont {cut} avant la réponse du nœud")
        print("TOUT OK")
    finally:
        for n in nodes:
            n.stop()
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
