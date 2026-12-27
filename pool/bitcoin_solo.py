"""One solo Stratum V1 listener per Bitcoin Core node. No wallet access."""
import argparse
import asyncio
import base64
import collections
import hashlib
import http.client
import json
import secrets
import struct
import time
from pathlib import Path

from chains import CLIENTS, payout_script, validate_template
from merged import NMC_ID, BDLXS_ID, Tree
from bdlxs_regtest import Lab
from contextlib import AsyncExitStack


def digest(data):
    return hashlib.sha256(hashlib.sha256(data).digest()).digest()


def compact(n):
    if n < 253:
        return bytes([n])
    return b"\xfd" + struct.pack("<H", n) if n < 65536 else b"\xfe" + struct.pack("<I", n)


def output(value, script):
    return struct.pack("<Q", value) + compact(len(script)) + script


def branch_for(transactions):
    level = [bytes(32)] + [bytes.fromhex(tx["txid"])[::-1] for tx in transactions]
    branch = []
    while len(level) > 1:
        branch.append(level[1])
        if len(level) % 2:
            level.append(level[-1])
        level = [digest(level[i] + level[i + 1]) for i in range(0, len(level), 2)]
    return branch


class Core:
    def __init__(self, port, cookie, symbol="BTC", network="regtest"):
        self.symbol = symbol
        self.network = network
        self.port = port
        self.cookie = cookie
        self.lock = asyncio.Lock()
        self.cached = None
        self.updated = 0

    async def check(self):
        node = await self.call("getnetworkinfo")
        state = await self.call("getblockchaininfo")
        if not node["subversion"].startswith(CLIENTS[self.symbol]):
            raise ValueError("Unexpected RPC daemon")
        if state["chain"] != self.network or state.get("initialblockdownload", True):
            raise ValueError("Unexpected network or node still syncing")
        if self.symbol == "PPC" and "/Peercoin:" not in node["subversion"]:
            raise ValueError("Peercoin RPC required")
        if self.symbol == "BTC" and (
            "/Peercoin:" in node["subversion"] or "createauxblock" in await self.call("help")
        ):
            raise ValueError("Bitcoin RPC required")
        if self.symbol == "NMC" and "createauxblock" not in await self.call("help"):
            raise ValueError("Namecoin RPC required")

    async def template(self):
        async with self.lock:
            if self.cached is None or time.monotonic() - self.updated >= 2:
                if self.network == "main":
                    state = await self.call("getblockchaininfo")
                    if state["chain"] != "main" or state.get("initialblockdownload", True):
                        raise ValueError("RPC node is not ready")
                options = {"rules": ["segwit"]}
                if self.symbol == "LCC":
                    options["powalgo"] = "sha256d"
                template = await self.call("getblocktemplate", options)
                validate_template(template, self.symbol, self.network)
                self.cached = template
                self.updated = time.monotonic()
            return self.cached

    def request(self, method, params):
        auth = base64.b64encode(self.cookie.read_bytes().strip()).decode()
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        try:
            conn.request("POST", "/", json.dumps(dict(method=method, params=params, id=1)),
                         {"Authorization": "Basic " + auth, "Content-Type": "application/json"})
            reply = json.load(conn.getresponse())
            if reply.get("error"):
                raise ValueError(method + " failed")
            return reply["result"]
        finally:
            conn.close()

    async def call(self, method, *params):
        return await asyncio.to_thread(self.request, method, params)

    async def script(self, address):
        result = await self.call("validateaddress", address)
        return payout_script(self.symbol, address, result, self.network)


class Job:
    def __init__(self, template, miner, pool, extra, child=None, trial=None):
        self.trial = trial
        self.targets = {}
        leaves = {}
        self.child = child
        self.aux_header = None
        self.template = template
        self.extra = extra
        self.id = secrets.token_hex(8)
        height = template["height"]
        height_bytes = height.to_bytes((height.bit_length() + 8) // 8, "little")
        prefix = bytes([80 + height]) if height <= 16 else compact(len(height_bytes)) + height_bytes
        prefix += b"\x08/BDLpool"
        if child:
            aux_version = child.template["version"] | 0x100
            self.aux_header = child.candidate(bytes(4), child.template["curtime"], 0, aux_version,
                                              auxiliary=True)
            if aux_version >> 16 != NMC_ID:
                raise ValueError("Wrong Namecoin chain ID")
            leaves[NMC_ID] = digest(self.aux_header[:80])
            self.targets[NMC_ID] = child.target
        if trial:
            if trial["chainid"] != BDLXS_ID:
                raise ValueError("Wrong BDLXS chain ID")
            leaves[BDLXS_ID] = bytes.fromhex(trial["hash"])[::-1]
            self.targets[BDLXS_ID] = int(trial["target"], 16)
        if leaves:
            self.tree = Tree(leaves, digest)
            prefix += self.tree.commitment
        if len(prefix) + 8 > 100:
            raise ValueError("Coinbase script too large")
        self.first = struct.pack("<I", template.get("coinbase_version", 2)) + b"\x01" + bytes(32) + b"\xff" * 4 + compact(len(prefix) + 8) + prefix
        required = template.get("required_outputs", [])
        reward = template["coinbasevalue"] - sum(amount for amount, _ in required)
        fee = reward // 50
        if fee < 546:
            raise ValueError("Fee below payout threshold")
        outputs = [output(reward - fee, miner), output(fee, pool)]
        outputs.extend(output(amount, script) for amount, script in required)
        self.witness = template.get("default_witness_commitment")
        if self.witness:
            outputs.append(output(0, bytes.fromhex(self.witness)))
        self.last = b"\xff" * 4 + compact(len(outputs)) + b"".join(outputs) + bytes(4)
        # BCH and ABC require a coinbase of at least 100 bytes.
        if len(self.first) + 8 + len(self.last) < 100:
            raise ValueError("Short coinbase")
        self.branch = branch_for(template["transactions"])
        self.previous = bytes.fromhex(template["previousblockhash"])[::-1]
        self.target = int(template["target"], 16)

    def threshold(self):
        return max([self.target, *self.targets.values()])

    def notify(self, clean):
        t = self.template
        prev = b"".join(self.previous[i:i+4][::-1] for i in range(0, 32, 4))
        return [self.id, prev.hex(), self.first.hex(), self.last.hex(),
                [h.hex() for h in self.branch], f"{t['version']:08x}", t["bits"],
                f"{t['curtime']:08x}", clean]

    def candidate(self, extra2, timestamp, nonce, version, auxiliary=False):
        t = self.template
        coinbase = self.first + self.extra + extra2 + self.last
        root = digest(coinbase)
        for sibling in self.branch:
            root = digest(root + sibling)
        header = struct.pack("<I", version) + self.previous + root
        header += struct.pack("<III", timestamp, int(t["bits"], 16), nonce)
        work = int.from_bytes(digest(header), "little")
        proofs = {
            chain: self.tree.proof(chain, header, coinbase, self.branch, compact)
            for chain, target in self.targets.items() if work <= target
        }
        if not auxiliary and work > self.target:
            return work, None, proofs
        if self.witness:
            coinbase = coinbase[:4] + b"\x00\x01" + coinbase[4:-4] + b"\x01\x20" + bytes(32) + bytes(4)
        txs = t["transactions"]
        body = compact(1 + len(txs)) + coinbase + b"".join(bytes.fromhex(tx["data"]) for tx in txs)
        if t.get("empty_signature"):
            body += bytes(1)
        if auxiliary:
            return header + body
        return work, header + body, proofs


DIFF_ONE = 0xffff << 208


def word(value):
    if not isinstance(value, str) or len(value) != 8 or len(bytes.fromhex(value)) != 4:
        raise ValueError("Expected 4 bytes")
    return int(value, 16)


async def session(reader, writer, core, pool, difficulty, aux=None, aux_pool=None, lab=None):
    if lab and (core.network != "regtest" or core.symbol != "BTC" or (aux and aux.network != "regtest")):
        raise ValueError("BDLXS supports regtest only")
    extra = secrets.token_bytes(4)
    jobs = collections.OrderedDict()
    seen = set()
    subscribed = False
    user = None
    mask = 0
    share_target = DIFF_ONE // difficulty

    def send(method, params):
        message = dict(id=None, method=method, params=params)
        writer.write(json.dumps(message).encode() + b"\n")

    async def refresh():
        template = await core.template()
        child = Job(await aux.template(), aux_miner, aux_pool, extra) if aux else None
        trial = await lab.template(bxl_miner) if lab else None
        job = Job(template, miner, pool, extra, child, trial)
        clean = not jobs or next(reversed(jobs.values())).previous != job.previous
        if aux and not clean:
            clean = next(reversed(jobs.values())).child.previous != child.previous
        if lab and not clean:
            clean = next(reversed(jobs.values())).trial["previousblockhash"] != trial["previousblockhash"]
        if clean:
            jobs.clear()
            seen.clear()
        if len(jobs) >= 8:
            jobs.popitem(last=False)
        jobs[job.id] = job
        send("mining.set_difficulty", [min(difficulty, DIFF_ONE / job.threshold())])
        send("mining.notify", job.notify(clean))
        await asyncio.wait_for(writer.drain(), 5)

    async def submit(params):
        if len(params) not in (5, 6) or params[0] != user or user is None:
            raise ValueError("Unauthorized worker")
        job = jobs.get(params[1])
        if job is None:
            raise ValueError("Stale job")
        extra2, timestamp, nonce = map(word, params[2:5])
        if core.symbol == "LCC" and nonce == 192:
            raise ValueError("Nonce reserved for Hive")
        version = job.template["version"]
        if len(params) == 6:
            bits = word(params[5])
            if not mask or bits & ~mask:
                raise ValueError("Invalid version mask")
            version = (version & ~mask) | bits
        if not job.template["mintime"] <= timestamp <= time.time() + 7200:
            raise ValueError("Invalid timestamp")
        work, block, proofs = job.candidate(extra2.to_bytes(4, "big"), timestamp, nonce, version)
        if work > max(share_target, job.threshold()):
            raise ValueError("Low difficulty")
        if work in seen:
            raise ValueError("Duplicate share")
        submissions = []
        if block:
            submissions.append((core, core.call("submitblock", block.hex())))
        if NMC_ID in proofs:
            child = job.aux_header
            raw = child[:80] + proofs[NMC_ID] + child[80:]
            submissions.append((aux, aux.call("submitblock", raw.hex())))
        if BDLXS_ID in proofs:
            submissions.append((lab, lab.call("submitauxblock", job.trial["hash"], proofs[BDLXS_ID].hex())))
        if submissions:
            # One rejection must not suppress a valid block on any other chain.
            results = await asyncio.gather(*(call for _, call in submissions), return_exceptions=True)
            accepted = False
            for (node, _), result in zip(submissions, results):
                if node is not lab:
                    node.cached = None
                ok = result is True if node is lab else result is None
                accepted |= ok
                print(node.symbol, "accepted" if ok else "rejected", flush=True)
            if not accepted:
                raise ValueError("Rejected block")
        seen.add(work)
        return bool(submissions)

    try:
        deadline = time.monotonic() + 20
        while True:
            if time.monotonic() >= deadline:
                if user is None:
                    return
                await refresh()
                deadline = time.monotonic() + 10
            try:
                line = await asyncio.wait_for(reader.readline(), max(.01, deadline - time.monotonic()))
            except TimeoutError:
                continue
            if not line:
                break
            message = json.loads(line)
            if not isinstance(message, dict) or not isinstance(message.get("params", []), list):
                break
            method = message["method"]
            params = message.get("params", [])
            result = error = None
            try:
                if method == "mining.subscribe" and not subscribed:
                    subscribed = True
                    result = [[["mining.notify", extra.hex()]], extra.hex(), 4]
                elif method == "mining.configure" and not user:
                    mask = word(params[1].get("version-rolling.mask", "ffffffff")) & 0x1fffe000
                    result = {"version-rolling": bool(mask), "version-rolling.mask": f"{mask:08x}"}
                elif method == "mining.authorize" and subscribed and user is None:
                    name = params[0]
                    if not isinstance(name, str) or len(name) > (288 if lab else 128):
                        raise ValueError("Invalid worker")
                    addresses = name.split(".", 1)[0].split("+")
                    if len(addresses) != 1 + bool(aux) + bool(lab):
                        raise ValueError("Wrong number of payout addresses")
                    miner = await core.script(addresses[0])
                    if aux:
                        aux_miner = await aux.script(addresses[1])
                    if lab:
                        bxl_miner = addresses[-1]
                        await lab.template(bxl_miner)
                    user = name
                    result = True
                    deadline = 0
                elif method == "mining.submit":
                    found = await submit(params)
                    result = True
                    if found or len(seen) >= 4096:
                        jobs.clear()
                        deadline = 0
                else:
                    error = [20, "Unsupported request", None]
            except (ValueError, KeyError, TypeError, IndexError):
                error = [20, "Invalid request or rejected share", None]
            writer.write(json.dumps(dict(id=message.get("id"), result=result, error=error)).encode() + b"\n")
            await asyncio.wait_for(writer.drain(), 5)
    except (OSError, ValueError, TypeError, KeyError, TimeoutError, http.client.HTTPException):
        pass
    finally:
        writer.close()


async def serve(args):
    async with AsyncExitStack() as stack:
        lab = None
        if args.bdlxs_regtest or args.bdlxs_fee_address or args.bdlxs_journal:
            if not args.bdlxs_regtest or not args.bdlxs_fee_address:
                raise ValueError("Specify the BDLXS binary and regtest fee address together")
            lab = await stack.enter_async_context(Lab.open(
                args.bdlxs_regtest, args.bdlxs_fee_address, args.coin, args.chain, args.bdlxs_journal
            ))
        await listen(args, lab)


async def listen(args, lab):
    core = Core(args.rpc, args.cookie, args.coin, args.chain)
    if args.coin == "LCC" and args.chain != "regtest":
        raise ValueError("LCC regtest verification pending")
    await core.check()
    pool = await core.script(args.fee_address)
    aux = aux_pool = None
    if any((args.nmc_rpc, args.nmc_cookie, args.nmc_fee_address)):
        if args.coin != "BTC" or not all((args.nmc_rpc, args.nmc_cookie, args.nmc_fee_address)):
            raise ValueError("BTC + NMC needs a separate Namecoin RPC, cookie and fee address")
        aux = Core(args.nmc_rpc, args.nmc_cookie, "NMC", args.chain)
        await aux.check()
        aux_pool = await aux.script(args.nmc_fee_address)
        await aux.template()
    await core.template()
    if not 1 <= args.difficulty <= 2**32:
        raise ValueError("Invalid difficulty")
    server = await asyncio.start_server(
        lambda r, w: session(r, w, core, pool, args.difficulty, aux, aux_pool, lab),
        "127.0.0.1", args.port, limit=4096,
    )
    async with server:
        await server.serve_forever()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--coin", choices=["BTC", "BCH", "XEC", "DGB", "PPC", "LCC"], default="BTC")
    parser.add_argument("--bdlxs-regtest", type=Path, help="Local experimental binary; BTC regtest only")
    parser.add_argument("--bdlxs-journal", type=Path, help="Local verified blocks and AuxPoW proofs")
    parser.add_argument("--bdlxs-fee-address", help="BDLXS regtest commission address")
    parser.add_argument("--nmc-rpc", type=int)
    parser.add_argument("--nmc-cookie", type=Path)
    parser.add_argument("--nmc-fee-address")
    parser.add_argument("--chain", choices=["main", "regtest"], required=True)
    parser.add_argument("--rpc", required=True, type=int)
    parser.add_argument("--cookie", type=Path, required=True)
    parser.add_argument("--fee-address", required=True)
    parser.add_argument("--port", type=int, default=3334)
    parser.add_argument("--difficulty", type=int, default=256)
    asyncio.run(serve(parser.parse_args()))
