"""Local BDLXS regtest only. Never open an RPC port, read a wallet or run a shell."""
import asyncio
import json
from contextlib import asynccontextmanager
from pathlib import Path

from merged import BDLXS_ID, MAGIC


class Lab:
    symbol = "BDLXS"

    def __init__(self, process, fee_address):
        self.process = process
        self.fee_address = fee_address
        self.lock = asyncio.Lock()

    @classmethod
    @asynccontextmanager
    async def open(cls, binary, fee_address, symbol, network, journal=None):
        if network != "regtest" or symbol != "BTC" or not fee_address:
            raise ValueError("BDLXS requires Bitcoin regtest and a separate regtest fee address")
        binary = Path(binary).resolve(strict=True)
        process = await asyncio.create_subprocess_exec(
            binary, "--regtest", fee_address, *(["--journal", journal] if journal else []),
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, limit=10_001_024,
        )
        try:
            lab = cls(process, fee_address)
            if await lab.call("getblockcount") != 0 and not journal:
                raise ValueError("Expected an isolated regtest genesis")
            yield lab
        finally:
            process.stdin.close()
            try:
                await asyncio.wait_for(process.wait(), 10)
            except TimeoutError:
                process.kill()
                await process.wait()

    async def call(self, method, *params):
        async with self.lock:
            if self.process.returncode is not None:
                raise ValueError("BDLXS process stopped")
            try:
                async with asyncio.timeout(90 if method == "getblockcount" else 15):
                    stream = self.process.stdin
                    stream.write(json.dumps(dict(id=1, method=method, params=params)).encode() + b"\n")
                    await stream.drain()
                    reply = json.loads(await self.process.stdout.readline())
            except (TimeoutError, asyncio.CancelledError, ValueError, OSError):
                # If the stream is out of sync, never consume a previous worker's answer.
                if self.process.returncode is None:
                    self.process.kill()
                raise
            if reply["id"] != 1 or reply["error"]:
                raise ValueError("BDLXS rejected " + method)
            return reply["result"]

    async def template(self, address):
        job = await self.call("createauxblock", address, self.fee_address)
        expected = MAGIC + bytes.fromhex(job["hash"]) + bytes.fromhex("0100000000000000")
        if job["chainid"] != BDLXS_ID or bytes.fromhex(job["commitment"]) != expected:
            raise ValueError("Invalid BDLXS job")
        return job


async def sync_branch(source, destination, genesis, max_blocks=256):
    """Relay a bounded local branch. The receiving node validates all proofs."""
    cursor = await source.call("getbestblockhash")
    missing = []
    while cursor != genesis:
        try:
            await destination.call("getblock", cursor)
            break
        except ValueError as exc:
            if str(exc) != "BDLXS rejected getblock":
                raise
        if len(missing) >= max_blocks:
            raise ValueError("branch exceeds local sync limit")
        entry = await source.call("getmpblock", cursor)
        if sum(len(item["frame"]) for item in missing) + len(entry["frame"]) > 32_000_000:
            raise ValueError("branch exceeds transfer budget")
        missing.append(entry)
        cursor = entry["previousblockhash"]
    for entry in reversed(missing):
        await destination.call("submitmpblock", entry["frame"])
    return len(missing)
