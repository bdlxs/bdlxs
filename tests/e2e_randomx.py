#!/usr/bin/env python3
"""Essai réel des blocs RandomX en regtest : deux nœuds, un mineur, une synchronisation complète.

    python3 tests/e2e_randomx.py                 (mineur écrit ici : il demande au nœud de calculer)
    XMRIG=/usr/bin/xmrig python3 tests/e2e_randomx.py   (vrai XMRig, un fil, priorité basse)
"""
import json, os, shutil, socket, subprocess, sys, tempfile, time

from e2e_regtest import BIN, free_port, p2wpkh_script, rpc

R = 5            # premier bloc où RandomX est permis
TURNS = int(os.environ.get("TURNS", "40"))
XMRIG = os.environ.get("XMRIG")


def main():
    tmp = tempfile.mkdtemp(prefix="monnaie-e2e-rx-")
    procs = {}

    def start(name, height=R, *more):
        ports = procs.get(name, (None, None, free_port(), free_port()))
        d = os.path.join(tmp, name)
        os.makedirs(d, exist_ok=True)
        log = open(d + ".log", "a")
        p = subprocess.Popen([BIN, "--node", "--regtest", "--randomx-height", str(height),
                              "--datadir", d, "--rpc-listen", f"127.0.0.1:{ports[2]}",
                              "--listen", f"127.0.0.1:{ports[3]}", *more], stderr=log,
                             env={**os.environ, "BDL_CPU_FEE_ADDRESS": home})
        procs[name] = (p, log, ports[2], ports[3])
        return p

    def stop(name):
        p = procs[name][0]
        if p.poll() is None:
            p.kill()
        p.wait()

    def ask(name, method, *params):
        return rpc(procs[name][2], method, list(params))

    def wait(what, test, secs=60):
        end = time.time() + secs
        while time.time() < end:
            try:
                if test():
                    return
            except (OSError, RuntimeError, IndexError, ValueError):
                pass
            time.sleep(0.1)
        for name in procs:
            print(name, open(os.path.join(tmp, name + ".log")).read()[-1500:], file=sys.stderr)
        raise SystemExit(f"attendu en vain : {what}")

    def height(name):
        return ask(name, "getblockcount")

    def tip(name):
        return ask(name, "getblockhash", height(name))

    def memory(name):
        with open(f"/proc/{procs[name][0].pid}/status") as f:
            return int(next(l for l in f if l.startswith("VmRSS")).split()[1]) // 1024

    def refused(why, *call):
        try:
            ask(*call)
        except RuntimeError as e:
            assert why in str(e), e
            return
        raise SystemExit(f"accepté à tort : {call}")

    miner, home = None, None
    try:
        cpu = free_port()
        w = [BIN, "wallet"]
        end = ["--regtest", "--datadir", os.path.join(tmp, "a")]
        os.makedirs(os.path.join(tmp, "a"))
        for args in (["new"], ["address"], ["address"]):
            r = subprocess.run([*w, *args, *end], capture_output=True, text=True)
            assert r.returncode == 0, r.stderr
            home, addr = (locals().get("addr"), r.stdout.strip())
        start("b")
        wait("le nœud b", lambda: height("b") == 0)
        start("a", R, "--peer", f"127.0.0.1:{procs['b'][3]}", "--cpu-stratum", f"127.0.0.1:{cpu}")
        wait("les deux nœuds reliés", lambda: ask("a", "getconnectioncount") == 1)

        # Avant la hauteur R, puis juste après
        ask("a", "generate", 2, home)
        refused("bad-algo", "a", "generate", 1, home, "randomx")
        ask("a", "generate", 2, home)
        before = memory("a"), memory("b")
        ask("a", "generate", 1, home, "randomx")
        refused("tour des processeurs", "a", "generate", 1, home, "randomx")
        wait("le bloc RandomX chez b", lambda: tip("b") == tip("a"))
        print(f"bloc RandomX {height('a')} accepté par les deux nœuds, jamais deux de suite ; "
              f"mémoire {before[1]} puis {memory('b')} Mio")

        # Le mineur : un bloc à chaque tour, payé à son adresse
        ask("a", "generate", 1, home)
        if XMRIG:
            log = open(os.path.join(tmp, "xmrig.log"), "w")
            miner = subprocess.Popen(["nice", "-n", "19", XMRIG, "-a", "rx/0", "-o", f"127.0.0.1:{cpu}",
                                      "-u", addr, "-p", "x", "-t", "1", "--randomx-mode=light",
                                      "--randomx-wrmsr=-1", "--no-color", "--retry-pause=1",
                                      "--donate-level=1"], stdout=log, stderr=log)
        for turn in range(3):
            h = height("a")
            began = time.time()
            if not XMRIG:
                s = socket.create_connection(("127.0.0.1", cpu), timeout=20)
                s.sendall((json.dumps({"id": 1, "method": "login",
                                       "params": {"login": addr, "pass": "x"}}) + "\n").encode())
                job = json.loads(s.makefile().readline())["result"]["job"]
                assert (job["algo"], job["height"], len(job["blob"])) == ("rx/0", h + 1, 152), job
                s.close()
                ask("a", "generate", 1, addr, "randomx")
            wait(f"le bloc du mineur, tour {turn}", lambda: height("a") == h + 1, 90)
            raw = ask("a", "getrawblock", h + 1)
            assert p2wpkh_script(addr).hex() in raw, "bloc payé à un autre"
            if XMRIG:
                # 2 % de commission sur les blocs des processeurs, le reste au mineur
                reward = ask("a", "getblock", str(h + 1))["reward"]
                for to, value in ((home, reward // 50), (addr, reward - reward // 50)):
                    out = value.to_bytes(8, "little").hex() + "16" + p2wpkh_script(to).hex()
                    assert out in raw, f"{value} attendu pour {to}"
            wait("ce bloc chez b", lambda: tip("b") == tip("a"))
            print(f"tour {turn + 1} : bloc {h + 1} trouvé en {time.time() - began:.1f} s, payé au mineur")
            ask("a", "generate", 1, home)
        if miner:
            miner.kill()
            miner.wait()

        # Synchronisation complète d'un nœud neuf
        for _ in range(TURNS):
            if ask("a", "getblocktemplate")["height"] and height("a"):
                try:
                    ask("a", "generate", 1, home, "randomx")
                except RuntimeError as e:
                    assert "tour des processeurs" in str(e), e
            ask("a", "generate", 1, home)
        began = time.time()
        start("c", R, "--peer", f"127.0.0.1:{procs['a'][3]}")
        wait("la synchronisation", lambda: tip("c") == tip("a"), 120)
        took = time.time() - began
        stats = ask("c", "getnetworkstats")
        print(f"nœud neuf à jour : {height('c')} blocs en {took:.1f} s, "
              f"{stats['randomx']['blocks']} blocs RandomX, {memory('c')} Mio")
        # Deux blocs SHA-256d concurrents : un bloc RandomX en plus ne fait pas gagner le sien
        stop("c")
        start("c")
        wait("c seul", lambda: ask("c", "getblocktemplate"))
        ask("a", "generate", 1, home)
        ask("c", "generate", 1, addr)
        ask("c", "generate", 1, addr, "randomx")
        ours, trick = tip("a"), tip("c")
        stop("c")
        start("c", R, "--peer", f"127.0.0.1:{procs['a'][3]}")
        wait("c relié", lambda: ask("c", "getconnectioncount") >= 1)
        time.sleep(5)
        assert (tip("a"), tip("c")) == (ours, trick), "un bloc RandomX a départagé deux branches"
        ask("a", "generate", 1, home)
        wait("la branche qui a un bloc SHA-256d de plus", lambda: tip("c") == tip("a"))
        print("bloc caché puis publié avec un bloc RandomX : sans effet, SHA-256d seul décide")
        # Redémarrage : même chaîne ; avec une autre règle, le nœud refuse de partir
        last = tip("c")
        stop("c")
        start("c")
        wait("le redémarrage", lambda: tip("c") == last)
        stop("c")
        p = start("c", 9)
        assert p.wait(timeout=60) != 0
        print("redémarrage bon ; une autre règle est refusée")
        print("OK")
    finally:
        if miner and miner.poll() is None:
            miner.kill()
        if XMRIG and os.path.exists(os.path.join(tmp, "xmrig.log")):
            print(open(os.path.join(tmp, "xmrig.log")).read()[-2500:])
        for name in procs:
            stop(name)
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
