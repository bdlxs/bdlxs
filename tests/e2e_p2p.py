#!/usr/bin/env python3
"""Test de bout en bout du réseau entre nœuds, en regtest, sur la boucle locale :
trois nœuds A ← B ← C (relais à travers B), une transaction relayée puis confirmée,
une réorganisation vers la chaîne de plus de travail, et un faux pair qui triche.

Lancer depuis la racine du dépôt après `cargo build --release` :
    python3 tests/e2e_p2p.py
"""
import hashlib, json, os, shutil, socket, struct, subprocess, tempfile, threading, time

from e2e_regtest import free_port, p2wpkh_script

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.environ.get("MONNAIE_BIN", os.path.join(ROOT, "target", "release", "monnaie"))
# MONNAIE_ASERT=50 : refait l'essai avec ASERT + secours à partir du bloc 50.
ASERT = ["--asert-height", os.environ["MONNAIE_ASERT"]] if "MONNAIE_ASERT" in os.environ else []
# MONNAIE_SLOW=80, en plus : un bloc toutes les 10 minutes à partir du bloc 80.
ASERT += ["--slow-height", os.environ["MONNAIE_SLOW"]] if "MONNAIE_SLOW" in os.environ else []
MAGIC = bytes([0xD9, 0x3C, 0x71, 0xA2])  # regtest


def sha256d(b):
    return hashlib.sha256(hashlib.sha256(b).digest()).digest()


def rpc(port, method, params=None):
    body = json.dumps({"id": 1, "method": method, "params": params or []}).encode()
    s = socket.create_connection(("127.0.0.1", port), timeout=30)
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


class Node:
    def __init__(self, name, tmp):
        self.name = name
        self.dir = os.path.join(tmp, name)
        os.makedirs(self.dir)
        self.rpc_port = free_port()
        self.p2p_port = free_port()
        self.proc = None
        self.log = []

    def start(self, peers=(), listen=True):
        args = [BIN, "--node", *ASERT, "--regtest", "--datadir", self.dir,
                "--rpc-listen", f"127.0.0.1:{self.rpc_port}"]
        if listen:
            args += ["--listen", f"127.0.0.1:{self.p2p_port}"]
        for p in peers:
            args += ["--peer", f"127.0.0.1:{p.p2p_port}"]
        self.proc = subprocess.Popen(args, stderr=subprocess.PIPE, text=True)
        threading.Thread(target=lambda: [self.log.append(l) for l in self.proc.stderr],
                         daemon=True).start()
        for _ in range(100):
            try:
                socket.create_connection(("127.0.0.1", self.rpc_port)).close()
                return
            except OSError:
                time.sleep(0.05)
        raise SystemExit(f"{self.name} : RPC injoignable\n{''.join(self.log)}")

    def stop(self):
        if self.proc:
            self.proc.terminate()
            self.proc.wait(timeout=5)
            self.proc = None

    def rpc(self, method, params=None):
        try:
            return rpc(self.rpc_port, method, params)
        except ConnectionError as e:
            state = self.proc.poll() if self.proc else "arrêté"
            raise RuntimeError(f"{self.name} (sortie : {state}) : {e}\n{''.join(self.log[-30:])}") from e

    def choose(self, block):
        r = subprocess.run([BIN, "chain", "choose", block, "--regtest", "--datadir", self.dir,
                            "--rpc", f"127.0.0.1:{self.rpc_port}"], capture_output=True, text=True)
        assert r.returncode == 0, f"{self.name} chain choose : {r.stderr}"
        return json.loads(r.stdout)

    def wallet(self, *args):
        r = subprocess.run([BIN, "wallet", *args, "--regtest", "--datadir", self.dir,
                            "--rpc", f"127.0.0.1:{self.rpc_port}"],
                           capture_output=True, text=True)
        assert r.returncode == 0, f"{self.name} wallet {args} : {r.stderr}"
        return r.stdout.strip()


def wait_for(what, cond, timeout, nodes):
    end = time.time() + timeout
    while time.time() < end:
        if cond():
            return
        time.sleep(0.1)
    logs = "\n".join(f"--- {n.name}\n{''.join(n.log[-30:])}" for n in nodes)
    raise SystemExit(f"échec : {what} en {timeout} s\n{logs}")


def same_tip(*nodes):
    return len({n.rpc("getbestblockhash") for n in nodes}) == 1


# --- faux pair --------------------------------------------------------------------------

def frame(cmd, payload):
    return (MAGIC + cmd.encode().ljust(12, b"\0") + struct.pack("<I", len(payload))
            + sha256d(payload)[:4] + payload)


def version_payload():
    addr = struct.pack("<Q", 0) + bytes(16) + struct.pack(">H", 0)
    ua = b"/faux/"
    return (struct.pack("<iQq", 70016, 9, int(time.time())) + addr + addr
            + struct.pack("<Q", 12345) + bytes([len(ua)]) + ua + struct.pack("<i", 0) + b"\x01")


def bad_bits_header(prev_display_hex):
    """En-tête au-dessus de `prev` avec une preuve de travail valide pour des `bits` faux."""
    prev = bytes.fromhex(prev_display_hex)[::-1]
    bits = 0x2000FFFF  # regtest attend 0x207fffff
    target = 0xFFFF << (8 * (0x20 - 3))
    t = int(time.time()) + 300
    for nonce in range(1 << 32):
        h = struct.pack("<i", 0x20000000) + prev + bytes(32) + struct.pack("<III", t, bits, nonce)
        if int.from_bytes(sha256d(h)[::-1], "big") <= target:
            return h
    raise SystemExit("aucun nonce")


def cheater_is_cut(node):
    s = socket.create_connection(("127.0.0.1", node.p2p_port), timeout=10)
    s.sendall(frame("version", version_payload()) + frame("verack", b""))
    time.sleep(0.5)
    header = bad_bits_header(node.rpc("getbestblockhash"))
    s.sendall(frame("headers", b"\x01" + header + b"\x00"))
    s.settimeout(10)
    try:
        while s.recv(65536):
            pass
    except (ConnectionResetError, socket.timeout) as e:
        if isinstance(e, socket.timeout):
            return False
    return True


def main():
    assert os.path.exists(BIN), f"{BIN} absent : lancer cargo build --release"
    tmp = tempfile.mkdtemp(prefix="monnaie-e2e-p2p-")
    a, b, c = Node("A", tmp), Node("B", tmp), Node("C", tmp)
    nodes = [a, b, c]
    try:
        # 1. A mine 101 blocs (coinbase mûre pour l'envoi) ; B suit A, C suit B.
        a.start()
        a.wallet("new")
        pay_a = a.wallet("address")
        assert len(a.rpc("generate", [101, pay_a])) == 101
        b.start(peers=[a])
        c.start(peers=[b])
        wait_for("même pointe sur A, B, C", lambda: same_tip(a, b, c), 20, nodes)
        assert c.rpc("getblockcount") == 101
        assert a.rpc("getconnectioncount") >= 1 and b.rpc("getconnectioncount") >= 2
        assert any(p["inbound"] for p in b.rpc("getpeerinfo")), b.rpc("getpeerinfo")
        print("1. trois nœuds synchronisés à la hauteur 101")

        # 2. Transaction de A relayée jusqu'à C ; C la mine ; A voit la confirmation.
        c.wallet("new")
        dest = c.wallet("address")
        txid = a.wallet("send", dest, "1")
        wait_for("transaction dans le mempool de C",
                 lambda: c.rpc("getmempoolinfo")["size"] == 1, 20, nodes)
        c.rpc("generate", [1, dest])
        wait_for("bloc de C chez A", lambda: same_tip(a, b, c), 20, nodes)
        assert a.rpc("getmempoolinfo")["size"] == 0
        coins = a.rpc("listunspent", [[p2wpkh_script(dest).hex()]])
        assert any(k["value"] == 100_000_000 and not k["coinbase"] and k["confirmations"] == 1
                   for k in coins), coins
        print(f"2. {txid} : relayée par B, minée par C, confirmée chez A")

        # Le portefeuille reconnaît un refus à ce texte, quelle que soit la langue du nœud.
        unknown = "0200000001" + "11" * 32 + "0000000000ffffffff01e803000000000000160014" + "22" * 20 + "00000000"
        try:
            a.rpc("sendrawtransaction", [unknown])
            raise SystemExit("transaction sans pièce acceptée")
        except RuntimeError as e:
            assert "transaction refusée" in str(e), e

        # 3. Réorganisation : C isolé mine 3 blocs, A en mine 1 ; C revient → sa chaîne gagne.
        c.stop()
        c.start(listen=False)  # ni pair ni écoute : mode solo
        c.rpc("generate", [3, dest])
        a.rpc("generate", [1, pay_a])
        wait_for("bloc de A chez B", lambda: same_tip(a, b), 20, nodes)
        c_tip = c.rpc("getbestblockhash")
        assert a.rpc("getbestblockhash") != c_tip
        c.stop()
        c.start(peers=[a])
        wait_for("A adopte la chaîne de C", lambda: a.rpc("getbestblockhash") == c_tip, 20, nodes)
        wait_for("B adopte la chaîne de C", lambda: b.rpc("getbestblockhash") == c_tip, 20, nodes)
        assert a.rpc("getblockcount") == 105
        print("3. réorganisation : A et B passent sur la chaîne de C (105 blocs)")

        # 4. Faux pair : en-tête aux mauvais bits → connexion coupée.
        assert cheater_is_cut(a), "le faux pair n'a pas été coupé"
        assert same_tip(a, b, c)
        print("4. faux pair coupé")
        print("TOUT OK")
    finally:
        for n in nodes:
            try:
                n.stop()
            except Exception:
                pass
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
