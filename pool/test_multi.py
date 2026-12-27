"""Stratum -> independent regtest daemons, including a Bitcoin/Namecoin AuxPoW."""
import asyncio
import json
import socket
import subprocess
import sys
import tempfile
import time
from contextlib import ExitStack, contextmanager
from pathlib import Path

from bitcoin_solo import Core, Job, session, digest
from chains import target_for

DAEMONS = {
    "PPC": "peercoind", "BCH": "bitcoind", "XEC": "bitcoind",
    "DGB": "digibyted", "NMC": "namecoind",
}


@contextmanager
def regtest(root, symbol):
    with tempfile.TemporaryDirectory() as directory:
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        binary = "bitcoind" if symbol == "BTC" else root / symbol.lower() / DAEMONS[symbol]
        args = [binary, "-regtest", "-listen=1", "-bind=127.0.0.1:" + str(port - 1),
                "-connect=0", "-dnsseed=0", "-dbcache=64", "-par=1",
                f"-datadir={directory}", f"-rpcport={port}"]
        if symbol == "PPC":
            args.append("-minting=0")
        if symbol == "DGB":
            args.append("-algo=sha256d")
        if symbol == "XEC":
            args.extend(["-simplegbt=1", "-enablertt=0"])
        proc = subprocess.Popen(args, stdout=subprocess.DEVNULL)
        try:
            core = Core(port, Path(directory) / "regtest/.cookie", symbol, "regtest")
            for _ in range(120):
                if proc.poll() is not None:
                    raise RuntimeError(f"{symbol} failed to start")
                try:
                    core.request("getblockcount", [])
                    break
                except (OSError, ValueError):
                    time.sleep(.1)
            else:
                raise TimeoutError(symbol)
            yield core, port - 1
        finally:
            proc.terminate()
            proc.wait(timeout=30)


async def prepare(node):
    if node.symbol != "BCH":
        await node.call("createwallet", "temporary")
    miner = await node.call("getnewaddress")
    fee = await node.call("getnewaddress")
    args = [101, miner]
    if node.symbol == "DGB":
        args += [1000000, "scrypt"]
    await node.call("generatetoaddress", *args)
    await node.check()
    return miner, fee


async def auxiliary_only(core, aux, payouts):
    # A parent header at difficulty one can still meet the Namecoin regtest target.
    core.cached = aux.cached = None
    t = dict(await core.template(), bits="1d00ffff", target=f"{target_for('1d00ffff'):064x}")
    _, worker, house = payouts[0]
    _, second, second_house = payouts[1]
    child = Job(await aux.template(), await aux.script(second), await aux.script(second_house), bytes(4))
    parent = Job(t, await core.script(worker), await core.script(house), bytes(4), child)
    for nonce in range(500):
        work, block, proofs = parent.candidate(bytes(4), t["curtime"], nonce, t["version"])
        proof = proofs.get(1)
        if proof and not block:
            assert parent.target < work <= child.target
            raw = parent.aux_header[:80] + proof + parent.aux_header[80:]
            assert await aux.call("submitblock", raw.hex()) is None
            assert await aux.call("getblockcount") == 103
            assert await core.call("getblockcount") == 102
            print("Auxiliary-only block accepted by Namecoin")
            return
    raise AssertionError("Missing auxiliary-only solution")


async def check(root, symbol):
    with ExitStack() as stack:
        core, port = stack.enter_context(regtest(root, symbol))
        if symbol in ("BCH", "XEC"):
            peer, _ = stack.enter_context(regtest(root, symbol))
            await peer.call("addnode", f"127.0.0.1:{port}", "onetry")
            for _ in range(75):
                if await core.call("getconnectioncount"):
                    break
                await asyncio.sleep(.1)
        miner, fee = await prepare(core)
        aux = aux_pool = None
        payouts = [(core, miner, fee)]
        if symbol == "BTC":
            aux, _ = stack.enter_context(regtest(root, "NMC"))
            other, aux_fee = await prepare(aux)
            aux_pool = await aux.script(aux_fee)
            payouts.append((aux, other, aux_fee))
            miner += "+" + other
        script = await core.script(fee)
        server = await asyncio.start_server(
            lambda r, w: session(r, w, core, script, 1, aux, aux_pool), "127.0.0.1", 0
        )
        async with server:
            reader, writer = await asyncio.open_connection("127.0.0.1", server.sockets[0].getsockname()[1])

            async def read():
                data = await asyncio.wait_for(reader.readline(), 10)
                assert data, "Stratum disconnected"
                return json.loads(data)

            async def send(name, params):
                writer.write(json.dumps(dict(id=1, method="mining." + name, params=params)).encode() + b"\n")
                return await read()

            extra = (await send("subscribe", []))["result"][1]
            user = miner + ".rig"
            assert (await send("authorize", [user, "x"]))["result"]
            assert (await read())["method"] == "mining.set_difficulty"
            job, prev, first, last, branch, version, bits, stamp, clean = (await read())["params"]
            root_hash = digest(bytes.fromhex(first + extra + "00000000" + last))
            for sibling in branch:
                root_hash = digest(root_hash + bytes.fromhex(sibling))
            parent = b"".join(bytes.fromhex(prev[i:i+8])[::-1] for i in range(0, 64, 8))
            header = bytes.fromhex(version)[::-1] + parent + root_hash + bytes.fromhex(stamp + bits)[:4][::-1] + bytes.fromhex(bits)[::-1]
            nonce = next(n for n in range(500) if int.from_bytes(digest(header + n.to_bytes(4, "little")), "little") <= target_for(bits))
            response = await send("submit", [user, job, "00000000", stamp, f"{nonce:08x}"])
            assert response["result"], response
            for node, worker, house in payouts:
                height = await node.call("getblockcount")
                assert height == 102, (node.symbol, height)
                block = await node.call("getblock", await node.call("getbestblockhash"), 2)
                outs = block["tx"][0]["vout"]
                for i, addr in enumerate((worker, house)):
                    assert bytes.fromhex(outs[i]["scriptPubKey"]["hex"]) == await node.script(addr)
                amounts = [round(o["value"] * ({"XEC": 100, "PPC": 10**6}.get(node.symbol, 10**8))) for o in outs[:2]]
                assert amounts[1] > 0 and sum(amounts) // 50 == amounts[1], amounts
                print(node.symbol, "verified", amounts)
            if aux:
                await auxiliary_only(core, aux, payouts)
            writer.close()
            await writer.wait_closed()


if __name__ == "__main__":
    for coin in sys.argv[2:] or ["BTC", "BCH", "XEC", "DGB", "PPC"]:
        asyncio.run(check(Path(sys.argv[1]).resolve(), coin))
