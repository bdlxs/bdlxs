#!/usr/bin/env python3
"""Un champ mal formé, reçu par le RPC ou par Stratum, est refusé sans arrêter le nœud.

Lancer depuis la racine du dépôt après `cargo build --release` :
    python3 tests/e2e_bad_input.py
`MONNAIE_BIN` choisit un autre binaire.
"""
import json, os, shutil, socket, subprocess, tempfile, time

from e2e_regtest import BIN as DEFAULT_BIN, free_port

BIN = os.environ.get("MONNAIE_BIN", DEFAULT_BIN)
# Longueur paire en octets, mais découpés au milieu d'un caractère ; puis un signe, admis par le
# lecteur de nombres de Rust.
BAD = ["aéa", "aéaaaaa", "é" * 4, "😀" * 2, "+f+f+f+f", "zz", "0", ""]


def rpc(port, method, params):
    body = json.dumps({"id": 1, "method": method, "params": params}, ensure_ascii=False).encode()
    with socket.create_connection(("127.0.0.1", port), timeout=10) as s:
        s.sendall(b"POST / HTTP/1.1\r\nContent-Length: %d\r\n\r\n" % len(body) + body)
        data = b""
        while chunk := s.recv(65536):
            data += chunk
    assert data, f"{method} {params} : connexion coupée sans réponse"
    return json.loads(data.split(b"\r\n\r\n", 1)[1])


def main():
    tmp = tempfile.mkdtemp(prefix="monnaie-bad-")
    rpc_port, stratum_port = free_port(), free_port()
    common = ["--regtest", "--datadir", tmp]
    wallet = lambda c: subprocess.run([BIN, "wallet", c, *common], check=True,
                                      capture_output=True, text=True).stdout.strip()
    wallet("new")
    payout = wallet("address")
    node = subprocess.Popen(
        [BIN, "--node", *common, "--rpc-listen", f"127.0.0.1:{rpc_port}",
         "--stratum", f"127.0.0.1:{stratum_port}", "--payout", payout,
         "--diff", "0.0001", "--min-diff", "0.0001"], stderr=subprocess.DEVNULL)
    failed = []

    def check(name, call):
        try:
            answer = call()
            assert answer["error"], f"accepté : {answer}"
        except (AssertionError, OSError, ValueError) as e:
            failed.append(f"{name} : {e}")
        assert node.poll() is None, f"{name} : LE NŒUD S'EST ARRÊTÉ (code {node.returncode})"

    try:
        for port in (rpc_port, stratum_port):
            for _ in range(100):
                try:
                    socket.create_connection(("127.0.0.1", port)).close()
                    break
                except OSError:
                    time.sleep(0.05)

        if os.environ.get("ONLY") != "stratum":
            for bad in BAD:
                for method in ("submitblock", "sendrawtransaction"):
                    check(f"{method} {bad!r}", lambda: rpc(rpc_port, method, [bad]))
                if bad:
                    check(f"listunspent {bad!r}", lambda: rpc(rpc_port, "listunspent", [[bad]]))

        s = socket.create_connection(("127.0.0.1", stratum_port), timeout=10)
        f = s.makefile("r")

        def send(o):
            s.sendall((json.dumps(o, ensure_ascii=False) + "\n").encode())

        def answer(i):
            while line := f.readline():
                m = json.loads(line)
                if m.get("id") == i and "method" not in m:
                    return m
                if m.get("method") == "mining.notify":
                    jobs.append(m["params"])
            raise OSError("connexion coupée")

        jobs = []
        worker = payout + ".essai"
        send({"id": 1, "method": "mining.subscribe", "params": ["essai"]})
        answer(1)
        send({"id": 2, "method": "mining.authorize", "params": [worker, "x"]})
        while not jobs:
            m = json.loads(f.readline())
            if m.get("method") == "mining.notify":
                jobs.append(m["params"])
        job, ntime = jobs[-1][0], jobs[-1][7]
        n = 10
        good = [worker, job, "00000000", ntime, "00000000"]
        for field in range(1, 5):
            for bad in BAD:
                if bad == "0" and field in (3, 4):
                    continue  # un nombre valable
                params = list(good)
                params[field] = bad
                n += 1
                send({"id": n, "method": "mining.submit", "params": params})
                check(f"mining.submit champ {field} {bad!r}", lambda: answer(n))
        assert not failed, "\n".join(failed)
        assert rpc(rpc_port, "getblockcount", [])["result"] == 0
        print("OK : aucun champ mal formé n'arrête le nœud")
    finally:
        if node.poll() is None:
            node.terminate()
        node.wait()
        shutil.rmtree(tmp)


if __name__ == "__main__":
    main()
