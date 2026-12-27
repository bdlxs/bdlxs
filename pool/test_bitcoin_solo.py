"""Integration with an isolated Bitcoin Core regtest. No external peers."""
import asyncio
import json
import socket
import subprocess
import tempfile
import time
from pathlib import Path

from bitcoin_solo import Core, digest, session


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


async def test(core):
    await core.call("createwallet", "temporary")
    miner = await core.call("getnewaddress")
    pool = await core.call("getnewaddress")
    await core.call("generatetoaddress", 101, miner)
    for _ in range(3):
        await core.call("sendtoaddress", await core.call("getnewaddress"), 0.1)
    template = await core.call("getblocktemplate", {"rules": ["segwit"]})
    assert len(template["transactions"]) == 3
    total = template["coinbasevalue"]
    assert total > 5_000_000_000
    fee_script = await core.script(pool)
    server = await asyncio.start_server(
        lambda r, w: session(r, w, core, fee_script, 1), "127.0.0.1", 0
    )
    async with server:
        reader, writer = await asyncio.open_connection("127.0.0.1", server.sockets[0].getsockname()[1])

        async def receive():
            return json.loads(await asyncio.wait_for(reader.readline(), 5))

        async def send(method, params):
            writer.write(json.dumps(dict(id=1, method="mining." + method, params=params)).encode() + b"\n")
            return await receive()

        extra = (await send("subscribe", []))["result"][1]
        assert (await send("authorize", ["invalid.worker", "x"]))["error"]
        user = miner + ".test"
        assert (await send("authorize", [user, "x"]))["result"]
        assert (await receive())["method"] == "mining.set_difficulty"
        job, prev, first, last, branch, version, bits, stamp, clean = (await receive())["params"]
        assert clean and len(branch) == 2
        root = digest(bytes.fromhex(first + extra + "00000000" + last))
        for sibling in branch:
            root = digest(root + bytes.fromhex(sibling))
        previous = b"".join(bytes.fromhex(prev[i:i+8])[::-1] for i in range(0, 64, 8))
        header = bytes.fromhex(version)[::-1] + previous + root + bytes.fromhex(stamp)[::-1] + bytes.fromhex(bits)[::-1]
        target = int(bits[2:], 16) << (8 * (int(bits[:2], 16) - 3))
        nonce = next(i for i in range(500) if int.from_bytes(digest(header + i.to_bytes(4, "little")), "little") <= target)
        params = [user, job, "00000000", stamp, f"{nonce:08x}"]
        assert (await send("submit", params))["result"]
        assert (await receive())["method"] == "mining.set_difficulty"
        next_job = await receive()
        assert next_job["method"] == "mining.notify" and next_job["params"][-1]
        assert next_job["params"][0] != job
        assert (await send("submit", params))["error"]
        block = await core.call("getblock", await core.call("getbestblockhash"), 2)
        outs = block["tx"][0]["vout"]
        assert block["height"] == 102
        assert len(block["tx"]) == 4
        fee = total // 50
        assert [(o["scriptPubKey"]["address"], round(o["value"] * 100_000_000)) for o in outs[:2]] == [
            (miner, total - fee), (pool, fee)
        ]
        print(f"regtest: {total - fee} sat miner + {fee} sat pool verified")
        writer.close()
        await writer.wait_closed()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        rpc = port()
        subprocess.run(["bitcoind", "-regtest", "-daemonwait", "-listen=0", "-connect=0",
                        "-fallbackfee=0.0001", "-dnsseed=0", f"-datadir={tmp}", f"-rpcport={rpc}"], check=True)
        core = Core(rpc, Path(tmp) / "regtest/.cookie")
        try:
            asyncio.run(test(core))
        finally:
            core.request("stop", [])
            for _ in range(100):
                if not core.cookie.exists():
                    break
                time.sleep(.05)
