#!/usr/bin/env python3
"""HTLC (P2WSH) de bout en bout en regtest : verrouillage, retrait avec le secret, remboursement.

    cargo build --release && python3 tests/e2e_htlc.py

Aucune dépendance Python. La signature ci-dessous n'est pas en temps constant : clés de test seulement.
"""
import hashlib, os, secrets, shutil, socket, struct, subprocess, tempfile, time

from e2e_regtest import BIN, CHARSET, free_port, rpc, sha256d

COIN, FEE = 100_000_000, 10_000
sha = lambda b: hashlib.sha256(b).digest()


# --- secp256k1 minimal (clés jetables de regtest uniquement) ------------------------------
P = 2**256 - 2**32 - 977
N = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141
G = (0x79BE667EF9DCBBAC55A06295CE870B07029BFCDB2DCE28D959F2815B16F81798,
     0x483ADA7726A3C4655DA4FBFC0E1108A8FD17B448A68554199C47D08FFB10D4B8)


def add(a, b):
    if a is None:
        return b
    if b is None:
        return a
    if a[0] == b[0] and (a[1] + b[1]) % P == 0:
        return None
    m = 3 * a[0] * a[0] * pow(2 * a[1], -1, P) if a == b else (b[1] - a[1]) * pow(b[0] - a[0], -1, P)
    x = (m * m - a[0] - b[0]) % P
    return x, (m * (a[0] - x) - a[1]) % P


def mul(k, point=G):
    out = None
    while k:
        if k & 1:
            out = add(out, point)
        point, k = add(point, point), k >> 1
    return out


class PrivateKey:
    def __init__(self):
        self.d = secrets.randbelow(N - 1) + 1
        x, y = mul(self.d)
        self.pub = bytes([2 + (y & 1)]) + x.to_bytes(32, "big")

    def sign(self, digest):
        """Signature ECDSA au format DER, s bas."""
        k = secrets.randbelow(N - 1) + 1
        r = mul(k)[0] % N
        s = pow(k, -1, N) * (int.from_bytes(digest, "big") + r * self.d) % N
        s = min(s, N - s)

        def der(n):
            b = n.to_bytes(n.bit_length() // 8 + 1, "big")
            return b"\x02" + bytes([len(b)]) + b

        body = der(r) + der(s)
        return b"\x30" + bytes([len(body)]) + body


def p2wsh(script):
    """(scriptPubKey, adresse regtest) d'un witness script."""
    prog = sha(script)
    acc = bits = 0
    data = [0]
    for byte in prog:
        acc = (acc << 8) | byte
        bits += 8
        while bits >= 5:
            bits -= 5
            data.append((acc >> bits) & 31)
    if bits:
        data.append((acc << (5 - bits)) & 31)
    hrp = "rbxl"
    values = [ord(c) >> 5 for c in hrp] + [0] + [ord(c) & 31 for c in hrp] + data + [0] * 6
    chk = 1
    for v in values:
        top = chk >> 25
        chk = ((chk & 0x1FFFFFF) << 5) ^ v
        for i, g in enumerate((0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3)):
            if (top >> i) & 1:
                chk ^= g
    chk ^= 1
    data += [(chk >> 5 * (5 - i)) & 31 for i in range(6)]
    return b"\x00\x20" + prog, hrp + "1" + "".join(CHARSET[d] for d in data)


def push(b):
    assert len(b) < 76
    return bytes([len(b)]) + b


def scriptnum(n):
    out = n.to_bytes((n.bit_length() + 8) // 8, "little")
    return push(out)


def htlc(digest, claim_pub, refund_pub, locktime):
    return (b"\x63" + b"\x82" + scriptnum(32) + b"\x88" + b"\xa8" + push(digest) + b"\x88" + push(claim_pub)
            + b"\x67" + scriptnum(locktime) + b"\xb1\x75" + push(refund_pub) + b"\x68\xac")


def varint(n):
    assert n < 253
    return bytes([n])


def spend(coin, script, key, branch, locktime=0):
    """Dépense l'HTLC ; `branch` = éléments du témoin entre la signature et le script."""
    outpoint = bytes.fromhex(coin["txid"])[::-1] + struct.pack("<I", coin["vout"])
    seq = struct.pack("<I", 0xFFFFFFFE)
    dest = b"\x00\x14" + hashlib.new("ripemd160", sha(key.pub)).digest()
    out = struct.pack("<q", coin["value"] - FEE) + varint(len(dest)) + dest
    lock = struct.pack("<I", locktime)
    version, ht = struct.pack("<i", 2), struct.pack("<I", 1)
    preimage = (version + sha256d(outpoint) + sha256d(seq) + outpoint + varint(len(script)) + script
                + struct.pack("<q", coin["value"]) + seq + sha256d(out) + lock + ht)
    sig = key.sign(sha256d(preimage)) + b"\x01"
    witness = [sig, *branch, script]
    wit = varint(len(witness)) + b"".join(varint(len(w)) + w for w in witness)
    raw = version + b"\x00\x01\x01" + outpoint + b"\x00" + seq + b"\x01" + out + wit + lock
    return raw.hex(), dest.hex()


def refused(port, raw, what):
    try:
        rpc(port, "sendrawtransaction", [raw])
    except RuntimeError as e:
        print(f"  refusé ({what}) : {e}")
        return
    raise AssertionError(f"accepté à tort : {what}")


def main():
    tmp = tempfile.mkdtemp(prefix="bxl-htlc-")
    port = free_port()
    common = ["--regtest", "--datadir", tmp]

    def wallet(*args):
        r = subprocess.run([BIN, "wallet", *args, *common, "--rpc", f"127.0.0.1:{port}"],
                           capture_output=True, text=True)
        assert r.returncode == 0, f"wallet {args} : {r.stderr}"
        return r.stdout.strip()

    node = None
    try:
        wallet("new")
        miner = wallet("address")
        node = subprocess.Popen([BIN, "--node", *common, "--rpc-listen", f"127.0.0.1:{port}"],
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(100):
            try:
                socket.create_connection(("127.0.0.1", port)).close()
                break
            except OSError:
                time.sleep(0.1)
        mine = lambda n: rpc(port, "generate", [n, miner])
        height = lambda: rpc(port, "getblockcount")
        mine(101)

        alice, bob = PrivateKey(), PrivateKey()

        def lock(locktime):
            secret = secrets.token_bytes(32)
            script = htlc(sha(secret), bob.pub, alice.pub, locktime)
            spk, address = p2wsh(script)
            wallet("send", address, "1")
            mine(1)
            coins = rpc(port, "listunspent", [[spk.hex()]])
            assert len(coins) == 1 and coins[0]["value"] == COIN, coins
            return secret, script, spk, coins[0]

        print("1. Retrait avec le secret")
        secret, script, spk, coin = lock(height() + 20)
        refused(port, spend(coin, script, bob, [bytes(32), b"\x01"])[0], "mauvais secret")
        refused(port, spend(coin, script, alice, [secret, b"\x01"])[0], "mauvaise clé")
        raw, dest = spend(coin, script, bob, [secret, b"\x01"])
        rpc(port, "sendrawtransaction", [raw])
        mine(1)
        assert rpc(port, "listunspent", [[spk.hex()]]) == []
        assert bytes.fromhex(raw) in bytes.fromhex(rpc(port, "getrawblock", [height()]))
        print("OK : getrawblock contient la transaction SegWit")
        assert rpc(port, "listunspent", [[dest]])[0]["value"] == COIN - FEE
        print("  OK : Bob a reçu les fonds")

        print("2. Remboursement après délai")
        timeout = height() + 10
        secret, script, spk, coin = lock(timeout)
        raw, dest = spend(coin, script, alice, [b""], timeout)
        refused(port, raw, "avant le délai")
        refused(port, spend(coin, script, alice, [b""], 0)[0], "locktime à zéro")
        mine(timeout - height() - 1)
        refused(port, raw, "un bloc trop tôt")
        mine(1)
        refused(port, spend(coin, script, bob, [b""], timeout)[0], "Bob tente le remboursement")
        rpc(port, "sendrawtransaction", [raw])
        mine(1)
        assert bytes.fromhex(raw) in bytes.fromhex(rpc(port, "getrawblock", [height()]))
        print("OK : getrawblock contient la transaction SegWit")
        assert rpc(port, "listunspent", [[dest]])[0]["value"] == COIN - FEE
        print("  OK : Alice est remboursée")
        print("TOUT OK")
    finally:
        if node:
            node.terminate()
            node.wait(timeout=10)
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
