#!/usr/bin/env python3
"""Test de bout en bout de la pool publique en regtest : un mineur passe par la porte du relais,
trouve des blocs payés à sa propre adresse, et la page web montre tout cela.

    python3 tests/e2e_pool.py            (MONNAIE_BIN pour un autre binaire)
    python3 tests/e2e_pool.py --garder   (laisse la page ouverte jusqu'à Ctrl-C)
"""
import os, json, shutil, socket, struct, subprocess, sys, tempfile, time, urllib.error, urllib.request

from e2e_regtest import BIN, DIFF, MASK, ROLLED, free_port, rpc, sha256d


def flip32(b):
    return b"".join(b[i:i + 4][::-1] for i in range(0, 32, 4))


class Miner:
    def __init__(self, port, user):
        self.user, self.job, self.id = user, None, 10
        self.f = socket.create_connection(("127.0.0.1", port), timeout=20).makefile("rw")
        self.ask("mining.configure", [["version-rolling"], {"version-rolling.mask": "%08x" % MASK}])
        self.en1 = bytes.fromhex(self.ask("mining.subscribe", ["e2e/1.0"])["result"][1])
        assert self.ask("mining.authorize", [user, "x"])["result"] is True
        while self.job is None:
            self.read()

    def read(self):
        m = json.loads(self.f.readline())
        if m.get("method") == "mining.notify":
            self.job = m["params"]
        return m

    def ask(self, method, params):
        self.id += 1
        self.f.write(json.dumps({"id": self.id, "method": method, "params": params}) + "\n")
        self.f.flush()
        while True:
            m = self.read()
            if m.get("id") == self.id:
                return m

    def share(self):
        jid, prev, cb1, cb2, branch, ver, bits, ntime, _ = self.job
        en2 = bytes(4)
        root = sha256d(bytes.fromhex(cb1) + self.en1 + en2 + bytes.fromhex(cb2))
        for b in branch:
            root = sha256d(root + bytes.fromhex(b))
        head = struct.pack("<I", (int(ver, 16) & ~MASK) | ROLLED) + flip32(bytes.fromhex(prev)) \
            + root + struct.pack("<II", int(ntime, 16), int(bits, 16))
        target = (0xFFFF << 208) * round(1 / DIFF)
        nonce = 0
        while int.from_bytes(sha256d(head + struct.pack("<I", nonce))[::-1], "big") > target:
            nonce += 1
        return self.ask("mining.submit",
                        [self.user, jid, en2.hex(), ntime, "%08x" % nonce, "%08x" % ROLLED])


def main():
    tmp = tempfile.mkdtemp(prefix="monnaie-e2e-")
    rpc_port, home, public, web = (free_port() for _ in range(4))
    common = ["--regtest", "--datadir", tmp]
    procs = []

    def wallet(*args):
        r = subprocess.run([BIN, "wallet", *args, *common], capture_output=True, text=True)
        assert r.returncode == 0, r.stderr
        return r.stdout.strip()

    def get(path):
        with urllib.request.urlopen(f"http://127.0.0.1:{web}{path}", timeout=10) as r:
            return r.read()

    def api(path):
        return json.loads(get("/api/v1/" + path))

    def wait(port):
        for _ in range(100):
            try:
                return socket.create_connection(("127.0.0.1", port)).close()
            except OSError:
                time.sleep(0.1)
        raise SystemExit(f"port {port} jamais ouvert")

    try:
        wallet("new")
        house, visitor = wallet("address"), wallet("address")
        node = [BIN, "--node", *common, "--rpc-listen", f"127.0.0.1:{rpc_port}",
                "--stratum", f"127.0.0.1:{home}", "--payout", house,
                "--diff", str(DIFF), "--min-diff", str(DIFF)]
        # La porte du relais ne s'ouvre jamais sur le réseau.
        bad = subprocess.run([*node, "--stratum-relay", f"0.0.0.0:{public}"],
                             capture_output=True, text=True, timeout=10)
        assert bad.returncode != 0 and "127.0.0.1" in bad.stderr, bad

        env = os.environ.copy()
        env["BDL_POOL_ID"] = "nord-2"
        env.pop("BDL_POOL_FEE_ADDRESS", None)
        fee = 2 if "--fee" in sys.argv else 0
        if fee:
            env["BDL_POOL_FEE_ADDRESS"] = house
        web_env = dict(env, BDL_BXL_PPLNS_STRATUM="shared.example:3341", BDL_BTC_STRATUM="btc.example:3334",
                       BDL_BTC_NMC_STRATUM="merged.example:3338",
                       BDL_PPC_STRATUM="invalid@host:3335", BDL_LCC_STRATUM="host:0")
        procs.append(subprocess.Popen([*node, "--stratum-relay", f"127.0.0.1:{public}"], env=env,
                                      stderr=subprocess.DEVNULL))
        procs.append(subprocess.Popen(
            [BIN, "web", f"127.0.0.1:{web}", "pool.example:1234", "--regtest",
             "--rpc", f"127.0.0.1:{rpc_port}"], env=web_env, stderr=subprocess.DEVNULL))
        for p in (home, public, web):
            wait(p)
        rpc(rpc_port, "generate", [30, house])

        m = Miner(public, visitor + ".salon")
        good = 0
        while good < 5:
            r = m.share()
            assert r["result"] is True or r["error"][0] == 21, r
            good += r["result"] is True
        assert rpc(rpc_port, "getblockcount") == 35
        time.sleep(5.5)  # réponses gardées 5 s

        assert b"<!DOCTYPE html>" in get("/") and b"use strict" in get("/pool.js")
        s = api("status")
        assert s["network"]["height"] == 35 and s["pool"]["miners"] == 1, s
        assert s["stratum"] == "pool.example:1234" and s["pool"]["hashrate"] > 0, s
        blocks = api("blocks")
        assert [b["pool_id"] for b in blocks[:6]] == ["nord-2"] * 5 + [None]
        assert all(len(b["work_hex"]) == 64 and int(b["work_hex"], 16) > 0 for b in blocks)
        assert all(a["previous"] == b["hash"] for a, b in zip(blocks, blocks[1:]))
        assert [b["miner"] for b in blocks[:6]] == [visitor] * 5 + [house], blocks[:6]
        b = api("block/35")
        assert s["fee"] == fee
        assert s["mining_servers"] == {
            "BXL_PPLNS": {"stratum": "shared.example:3341", "fee": 2},
            "BTC": {"stratum": "btc.example:3334", "fee": 2},
            "BTC_NMC": {"stratum": "merged.example:3338", "fee": 2},
        }
        assert b'id="mining-coin"' in get("/")
        outputs = b["txs"][0]["outputs"]
        assert outputs[0] == {"value": (49 if fee else 50) * 10**8, "address": visitor}, b
        if fee:
            assert outputs[1] == {"value": 10**8, "address": house}, b
        w = api("miner/" + visitor)["workers"]
        assert len(w) == 1 and w[0]["name"] == "salon" and w[0]["blocks"] == 5, w
        for path in ("/wallet.json", "/api/v1/generate", "/../wallet.json", "/api/v1/block/99"):
            try:
                raise AssertionError((path, get(path)))
            except urllib.error.HTTPError as e:
                assert e.code == 404, (path, e.code)
        print("TOUT OK")
        if "--garder" in sys.argv:
            print(f"http://127.0.0.1:{web}/", visitor, flush=True)
            while True:
                m.share()
                time.sleep(8)
    finally:
        for p in procs:
            p.terminate()
            p.wait(timeout=5)
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
