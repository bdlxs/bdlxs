#!/usr/bin/env python3
"""Notifications ZeroMQ réelles, avec deux nœuds regtest.

    cargo build --release
    python3 tests/e2e_zmq.py  # nécessite pyzmq
"""
import os, shutil, socket, subprocess, sys, tempfile, time

import zmq
from zmq.utils.monitor import recv_monitor_message

from e2e_regtest import BIN, free_port, rpc


def main():
    tmp = tempfile.mkdtemp(prefix="monnaie-e2e-zmq-")
    ctx = zmq.Context()
    procs, subs, monitors = {}, {}, {}
    ports = set()
    while len(ports) < 6:
        ports.add(free_port())
    ports = iter(sorted(ports))
    config = {name: (next(ports), next(ports), next(ports)) for name in ("a", "b")}

    def endpoint(name):
        return f"tcp://127.0.0.1:{config[name][2]}"

    def start(name, *more, attached=False):
        rpc_port, p2p, _ = config[name]
        if attached:
            option = [f"--zmqpubhashblock={endpoint(name)}"]
        elif name == "a":
            option = ["--zmqpubhashblock", endpoint(name)]
        else:
            option = [f"-zmqpubhashblock={endpoint(name)}"]
        with open(os.path.join(tmp, name + ".log"), "a") as log:
            procs[name] = subprocess.Popen(
                [BIN, "--node", "--regtest", "--datadir", os.path.join(tmp, name),
                 "--rpc-listen", f"127.0.0.1:{rpc_port}", "--listen", f"127.0.0.1:{p2p}",
                 "--only-peers", *option, *more], stderr=log,
            )

    def stop(name):
        p = procs[name]
        if p.poll() is None:
            p.kill()
        p.wait()

    def ask(name, method, *params):
        return rpc(config[name][0], method, list(params))

    def wait(what, test, secs=30):
        end = time.monotonic() + secs
        while time.monotonic() < end:
            try:
                if test():
                    return
            except (OSError, RuntimeError, ValueError):
                pass
            time.sleep(0.1)
        raise AssertionError(f"attendu en vain : {what}")

    def monitor(name, event):
        s = monitors[name]
        end = time.monotonic() + 10
        while time.monotonic() < end:
            if s.poll(100) and recv_monitor_message(s)["event"] == event:
                return
        raise AssertionError(f"{name} : événement ZeroMQ {event} absent")

    def generate(seq_a, seq_b):
        expected, = ask("a", "generate", 1, address)
        for name, seq in (("a", seq_a), ("b", seq_b)):
            s = subs[name]
            assert s.poll(15_000), f"{name} : notification absente"
            frames = s.recv_multipart()
            assert frames == [b"hashblock", bytes.fromhex(expected), seq.to_bytes(4, "little")], frames
            assert ask(name, "getbestblockhash") == expected

    try:
        start("b")
        wait("le nœud b", lambda: ask("b", "getblockcount") == 0)
        peer = ("--peer", f"127.0.0.1:{config['b'][1]}")
        start("a", *peer)
        wait("les nœuds reliés", lambda: ask("a", "getconnectioncount") == 1)
        occupied = subprocess.run(
            [BIN, "--node", "--regtest", "--datadir", os.path.join(tmp, "occupied"),
             f"--zmqpubhashblock={endpoint('a')}"], capture_output=True, text=True, timeout=5,
        )
        assert occupied.returncode == 1 and endpoint("a") in occupied.stderr, occupied.stderr
        wallet = [BIN, "wallet"]
        args = ["--regtest", "--datadir", os.path.join(tmp, "a")]
        subprocess.run([*wallet, "new", *args], check=True, stdout=subprocess.DEVNULL)
        address = subprocess.check_output([*wallet, "address", *args], text=True).strip()

        for name in config:
            assert ask(name, "getzmqnotifications") == [
                {"type": "pubhashblock", "address": endpoint(name), "hwm": 1000}
            ]
            subs[name] = ctx.socket(zmq.SUB)
            monitors[name] = subs[name].get_monitor_socket()
            subs[name].setsockopt(zmq.SUBSCRIBE, b"hashblock")
            subs[name].connect(endpoint(name))
            monitor(name, zmq.EVENT_HANDSHAKE_SUCCEEDED)
        # L'abonnement suit la poignée de main et n'a pas d'accusé de réception.
        time.sleep(0.5)
        generate(0, 0)
        time.sleep(15)
        with socket.create_connection(("127.0.0.1", config["a"][2]), timeout=5) as garbage:
            garbage.sendall(b"?" * 64)
            generate(1, 1)
        generate(2, 2)

        stop("a")
        monitor("a", zmq.EVENT_DISCONNECTED)
        start("a", *peer, attached=True)
        wait("le nœud a redémarré et relié", lambda: ask("a", "getconnectioncount") == 1)
        monitor("a", zmq.EVENT_HANDSHAKE_SUCCEEDED)
        # libzmq ne renvoie l'abonnement que si le programme écoute, comme le fait une pool.
        assert not subs["a"].poll(1_000), "notification sans nouveau bloc"
        generate(0, 3)
        print("OK : mêmes pointes sur les deux nœuds, séquences, veille et reconnexion ZeroMQ")
    except Exception:
        for name in procs:
            with open(os.path.join(tmp, name + ".log")) as log:
                print(name, log.read()[-2000:], file=sys.stderr)
        raise
    finally:
        for s in (*subs.values(), *monitors.values()):
            s.close(linger=0)
        ctx.term()
        for name in procs:
            stop(name)
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
