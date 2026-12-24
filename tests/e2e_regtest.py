#!/usr/bin/env python3
"""Test de bout en bout en regtest : portefeuille, nœud solo, Stratum avec version rolling,
101 blocs minés par un faux mineur, puis un envoi confirmé.

Lancer depuis la racine du dépôt après `cargo build --release` :
    python3 tests/e2e_regtest.py
"""
import hashlib, json, os, random, shutil, socket, struct, subprocess, sys, tempfile, threading, time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.environ.get("MONNAIE_BIN", os.path.join(ROOT, "target", "release", "monnaie"))
# MONNAIE_ASERT=50 : refait l'essai avec ASERT + secours à partir du bloc 50.
ASERT = ["--asert-height", os.environ["MONNAIE_ASERT"]] if "MONNAIE_ASERT" in os.environ else []
# MONNAIE_SLOW=80, en plus : un bloc toutes les 10 minutes à partir du bloc 80.
ASERT += ["--slow-height", os.environ["MONNAIE_SLOW"]] if "MONNAIE_SLOW" in os.environ else []
DIFF = 0.00001  # une part de difficulté 256 demanderait ~10^12 hashs, hors de portée d'un CPU
MASK = 0x1FFFE000
ROLLED = 0x0001A000  # bits 13, 15 et 16 : au-delà des 3 bits que LCC laissait libres


def sha256d(b):
    return hashlib.sha256(hashlib.sha256(b).digest()).digest()


def free_port():
    """Port libre sous 32768 : au-dessus, Linux pourrait le donner à un autre programme avant
    que le nœud ne l'ouvre (ou pendant qu'il redémarre)."""
    while True:
        p = random.randrange(20_000, 32_000)
        with socket.socket() as s:
            try:
                s.bind(("127.0.0.1", p))
                return p
            except OSError:
                pass


# --- bech32 (BIP173), juste ce qu'il faut pour retrouver le script d'une adresse ---------
CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"


def p2wpkh_script(addr):
    hrp, data = addr.rsplit("1", 1)
    vals = [CHARSET.index(c) for c in data][:-6]
    acc = bits = 0
    prog = []
    for v in vals[1:]:
        acc = (acc << 5) | v
        bits += 5
        while bits >= 8:
            bits -= 8
            prog.append((acc >> bits) & 0xFF)
    assert vals[0] == 0 and len(prog) == 20, addr
    return bytes([0, 20] + prog)


def rpc(port, method, params=None):
    body = json.dumps({"id": 1, "method": method, "params": params or []}).encode()
    s = socket.create_connection(("127.0.0.1", port))
    s.sendall(b"POST / HTTP/1.1\r\nContent-Length: %d\r\n\r\n" % len(body) + body)
    data = b""
    while True:
        chunk = s.recv(65536)
        if not chunk:
            break
        data += chunk
    resp = json.loads(data.split(b"\r\n\r\n", 1)[1])
    if resp["error"]:
        raise RuntimeError(resp["error"])
    return resp["result"]


def main():
    assert os.path.exists(BIN), f"{BIN} absent : lancer cargo build --release"
    tmp = tempfile.mkdtemp(prefix="monnaie-e2e-")
    rpc_port, stratum_port = free_port(), free_port()
    common = ["--regtest", "--datadir", tmp]
    wallet_args = common + ["--rpc", f"127.0.0.1:{rpc_port}"]

    def wallet(*args):
        r = subprocess.run([BIN, "wallet", *args, *wallet_args], capture_output=True, text=True)
        assert r.returncode == 0, f"wallet {args} : {r.stderr}"
        return r.stdout.strip()

    node = None
    try:
        wallet("new")
        payout = wallet("address")
        dest = wallet("address")
        node = subprocess.Popen(
            [BIN, "--node", *ASERT, *common, "--rpc-listen", f"127.0.0.1:{rpc_port}",
             "--stratum", f"127.0.0.1:{stratum_port}", "--payout", payout,
             "--diff", str(DIFF), "--min-diff", str(DIFF)],
            stderr=subprocess.PIPE, text=True)
        log = []
        threading.Thread(target=lambda: [log.append(l) for l in node.stderr], daemon=True).start()
        for _ in range(50):
            try:
                socket.create_connection(("127.0.0.1", stratum_port)).close()
                break
            except OSError:
                time.sleep(0.1)

        s = socket.create_connection(("127.0.0.1", stratum_port))
        f = s.makefile("rw")
        state = {"notify": None, "diff": None}

        def send(o):
            f.write(json.dumps(o) + "\n")
            f.flush()

        def reply(i):
            """Lit jusqu'à la réponse `i`, en gardant le dernier job et la difficulté."""
            while True:
                m = json.loads(f.readline())
                if m.get("method") == "mining.notify":
                    state["notify"] = m["params"]
                elif m.get("method") == "mining.set_difficulty":
                    state["diff"] = m["params"][0]
                elif m.get("id") == i:
                    return m

        send({"id": 1, "method": "mining.configure",
              "params": [["version-rolling"], {"version-rolling.mask": "%08x" % MASK}]})
        r = reply(1)
        assert r["result"]["version-rolling.mask"] == "1fffe000", r
        send({"id": 2, "method": "mining.subscribe", "params": ["e2e/1.0"]})
        r = reply(2)
        en1 = bytes.fromhex(r["result"][1])
        send({"id": 3, "method": "mining.authorize", "params": [payout + ".e2e", "x"]})
        assert reply(3)["result"] is True
        while state["notify"] is None:
            m = json.loads(f.readline())
            if m.get("method") == "mining.notify":
                state["notify"] = m["params"]
            elif m.get("method") == "mining.set_difficulty":
                state["diff"] = m["params"][0]
        share_target = (0xFFFF << 208) * round(1 / DIFF)

        def flip32(b):
            return b"".join(b[i:i + 4][::-1] for i in range(0, 32, 4))

        def mine_one(next_id):
            jid, prev, cb1, cb2, branch, ver, bits, ntime, _clean = state["notify"]
            for x in range(1 << 30):
                en2 = struct.pack(">I", x)
                root = sha256d(bytes.fromhex(cb1) + en1 + en2 + bytes.fromhex(cb2))
                for b in branch:
                    root = sha256d(root + bytes.fromhex(b))
                version = (int(ver, 16) & ~MASK) | ROLLED
                head = struct.pack("<I", version) + flip32(bytes.fromhex(prev)) + root + \
                    struct.pack("<I", int(ntime, 16)) + struct.pack("<I", int(bits, 16))
                for nonce in range(200_000):
                    h = sha256d(head + struct.pack("<I", nonce))
                    if int.from_bytes(h[::-1], "big") <= share_target:
                        send({"id": next_id, "method": "mining.submit",
                              "params": [payout + ".e2e", jid, en2.hex(), ntime,
                                         "%08x" % nonce, "%08x" % ROLLED]})
                        return reply(next_id)
            raise SystemExit("aucune part trouvée")

        def mine_blocks(n, first_id):
            start = rpc(rpc_port, "getblockcount")
            i = first_id
            while rpc(rpc_port, "getblockcount") < start + n:
                r = mine_one(i)
                assert r["result"] is True or r["error"][0] == 21, r  # 21 : part périmée
                i += 1
            return i

        t0 = time.time()
        next_id = mine_blocks(101, 10)
        print(f"101 blocs minés en {time.time() - t0:.1f} s")
        assert rpc(rpc_port, "getblockcount") == 101

        bal = wallet("balance")
        print(bal)
        available = bal.splitlines()[0].split(":")[1].strip()
        assert float(available) > 0, bal
        txid = wallet("send", dest, "1")
        print(txid)
        # Le job courant date d'avant l'envoi : le bloc suivant reconstruit le template
        # (avec la transaction), celui d'après la confirme au plus tard.
        start = rpc(rpc_port, "getblockcount")
        mined = 0
        dest_script = p2wpkh_script(dest).hex()
        while True:
            next_id = mine_blocks(1, next_id)
            mined += 1
            coins = rpc(rpc_port, "listunspent", [[dest_script]])
            if coins or mined >= 2:
                break
        assert len(coins) == 1, coins
        assert coins[0]["value"] == 100_000_000, coins
        assert coins[0]["confirmations"] == 1, coins
        info = rpc(rpc_port, "getblockchaininfo")
        assert info["chain"] == "regtest" and info["initialblockdownload"] is False, info
        print("TOUT OK")
    finally:
        if node:
            node.terminate()
            node.wait(timeout=5)
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
