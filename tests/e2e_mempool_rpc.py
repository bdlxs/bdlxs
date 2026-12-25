#!/usr/bin/env python3
"""Validation gettxout et mempool sur un regtest temporaire."""

from e2e_swap_rpc import (
    BIN, COIN, FEE, PrivateKey,
    free_port, rpc, sha, htlc, p2wsh, spend,
)

import secrets
import socket
import subprocess
import tempfile
import time


def main():
    with tempfile.TemporaryDirectory(
        prefix="bxl-mempool-rpc-"
    ) as tmp:

        port = free_port()
        p2p = free_port()

        while p2p == port:
            p2p = free_port()

        common = ["--regtest", "--datadir", tmp]

        def wallet(*args):
            result = subprocess.run(
                [BIN, "wallet", *args, *common,
                 "--rpc", f"127.0.0.1:{port}"],
                capture_output=True,
                text=True,
            )

            assert result.returncode == 0, result.stderr
            return result.stdout.strip()

        def call(method, params=None):
            return rpc(port, method, params or [])

        def gettxout(txid, vout, mempool=True):
            return call(
                "gettxout", [txid, vout, mempool]
            )

        def rejected(params):
            try:
                call("gettxout", params)
            except RuntimeError:
                return

            raise AssertionError(
                f"Invalid parameters accepted: {params}"
            )

        wallet("new")
        miner = wallet("address")

        node = subprocess.Popen(
            [BIN, "--node", *common,
             "--rpc-listen", f"127.0.0.1:{port}",
             "--listen", f"127.0.0.1:{p2p}"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

        try:
            for _ in range(100):
                assert node.poll() is None, "Node stopped"

                try:
                    with socket.create_connection(
                        ("127.0.0.1", port), timeout=1
                    ):
                        pass
                    break
                except OSError:
                    time.sleep(0.1)
            else:
                raise RuntimeError("RPC startup timeout")

            assert call("getblockchaininfo")["chain"] == "regtest"

            def mine(n):
                return call("generate", [n, miner])

            mine(101)

            alice = PrivateKey()
            bob = PrivateKey()
            secret = secrets.token_bytes(32)

            script = htlc(
                sha(secret),
                bob.pub,
                alice.pub,
                call("getblockcount") + 30,
            )

            spk, address = p2wsh(script)

            wallet("send", address, "1")
            mine(1)

            coins = call("listunspent", [[spk.hex()]])

            assert len(coins) == 1

            coin = coins[0]
            txid = coin["txid"]
            vout = coin["vout"]

            # 1. Confirmed funding.
            output = gettxout(txid, vout)

            assert output is not None
            assert output["txid"] == txid
            assert output["vout"] == vout
            assert output["value"] == COIN
            assert output["script"] == spk.hex()
            assert output["confirmations"] == 1
            assert output["coinbase"] is False
            assert output["spendable"] is True
            assert output["mempool_checked"] is True
            assert output["height"] == call("getblockcount")
            assert output["bestblock"] == call("getbestblockhash")

            print("[OK] Confirmed HTLC funding")

            # 2. Six confirmations.
            mine(5)

            output = gettxout(txid, vout)

            assert output["confirmations"] == 6

            print("[OK] Six confirmations")

            # 3. Default mempool behavior.
            assert call(
                "gettxout", [txid, vout]
            ) == output

            print("[OK] Default include_mempool=true")

            # 4. Unknown outputs.
            assert gettxout("00" * 32, 0) is None
            assert gettxout(txid, 4294967295) is None

            print("[OK] Unknown outputs return null")

            # 5. Pending HTLC claim.
            raw, dest = spend(
                coin, script, bob, [secret, b"\x01"]
            )

            call("sendrawtransaction", [raw])

            assert gettxout(txid, vout, True) is None

            print("[OK] Pending spend detected")

            # 6. Chain-only view.
            chain_only = gettxout(txid, vout, False)

            assert chain_only is not None
            assert chain_only["value"] == COIN
            assert chain_only["mempool_checked"] is False

            print("[OK] Chain-only view preserved")

            # 7. Confirmed spend.
            mine(1)

            assert gettxout(txid, vout, True) is None
            assert gettxout(txid, vout, False) is None

            print("[OK] Confirmed spend detected")

            # 8. Recipient output.
            received = call("listunspent", [[dest]])

            assert len(received) == 1

            result = gettxout(
                received[0]["txid"],
                received[0]["vout"],
            )

            assert result["value"] == COIN - FEE
            assert result["script"] == dest
            assert result["confirmations"] == 1

            print("[OK] Recipient output verified")

            # 9. Invalid RPC parameters.
            for params in [
                [],
                [txid],
                ["invalid", 0],
                ["zz" * 32, 0],
                [txid, -1],
                [txid, 4294967296],
                [txid, "0"],
                [txid, 0, "true"],
                [txid, 0, True, 1],
            ]:
                rejected(params)

            print("[OK] Invalid parameters rejected")
            print("\nALL 9 SCENARIOS PASSED")

        finally:
            node.terminate()

            try:
                node.wait(timeout=10)
            except subprocess.TimeoutExpired:
                node.kill()
                node.wait()


if __name__ == "__main__":
    main()
