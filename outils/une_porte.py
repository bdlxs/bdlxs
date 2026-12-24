#!/usr/bin/env python3
"""Une seule porte pour la pool et le nœud : une_porte.py PORT PORT_POOL PORT_NOEUD

Écoute 127.0.0.1:PORT (sortie d'un tunnel). Une connexion qui commence par le premier octet du
réseau BDLXS va au port relais du nœud ; toute autre, ou muette, à celui de la pool (un mineur
envoie du texte JSON). Les octets passent tels quels ; ni l'une ni l'autre ne perd ses protections.
"""

import asyncio
import signal
import socket
import sys

NODE_BYTE = 0xB3  # premier octet des messages du réseau principal (`magic`, src/params.rs)
STUCK = 60  # secondes sans rien lire avant d'être coupé
SILENCE = 10  # secondes d'attente du premier octet
MAX_NODE, MAX_POOL = 64, 400  # connexions en même temps : le nœud ne peut pas prendre les places de la pool
MAX_WAITING = 200  # connexions encore muettes

stopping = asyncio.Event()
count = {"node": 0, "pool": 0, "waiting": 0}


def set_keepalive(writer):
    s = writer.get_extra_info("socket")
    s.setsockopt(socket.SOL_SOCKET, socket.SO_KEEPALIVE, 1)
    for name, value in (("TCP_KEEPIDLE", 60), ("TCP_KEEPINTVL", 20), ("TCP_KEEPCNT", 3)):
        if hasattr(socket, name):
            s.setsockopt(socket.IPPROTO_TCP, getattr(socket, name), value)


async def copy(reader, writer):
    while data := await reader.read(65536):
        writer.write(data)
        await asyncio.wait_for(writer.drain(), STUCK)
    if writer.can_write_eof():
        writer.write_eof()


async def shut(writer):
    """Ferme, en laissant 5 s à ce qui reste à envoyer : un visiteur qui ne lit rien est coupé."""
    writer.close()
    try:
        if not stopping.is_set():
            await asyncio.wait_for(writer.wait_closed(), 5)
    except (OSError, asyncio.TimeoutError):
        pass
    finally:
        writer.transport.abort()


async def first_bytes(reader):
    """Ce que le visiteur dit d'abord ; vide s'il se tait, `None` s'il est parti."""
    if count["waiting"] >= MAX_WAITING:
        return None
    count["waiting"] += 1
    try:
        return await asyncio.wait_for(reader.read(4096), SILENCE) or None
    except asyncio.TimeoutError:
        return b""
    finally:
        count["waiting"] -= 1


async def serve(reader, writer, ports):
    out = kind = None
    try:
        set_keepalive(writer)
        head = await first_bytes(reader)
        if head is None:
            return
        want = "node" if head[:1] == bytes([NODE_BYTE]) else "pool"
        if count[want] >= {"node": MAX_NODE, "pool": MAX_POOL}[want]:
            return
        kind = want
        count[kind] += 1
        back, out = await asyncio.wait_for(asyncio.open_connection("127.0.0.1", ports[kind]), 5)
        set_keepalive(out)
        out.write(head)
        ways = [asyncio.create_task(copy(reader, out)), asyncio.create_task(copy(back, writer))]
        try:
            # Dès qu'un côté a fini, l'autre a peu de temps pour terminer.
            await asyncio.wait(ways, return_when=asyncio.FIRST_COMPLETED)
            await asyncio.wait(ways, timeout=5)
        finally:
            for w in ways:
                w.cancel()
            await asyncio.gather(*ways, return_exceptions=True)
    except (OSError, asyncio.TimeoutError):
        pass
    finally:
        # La place n'est rendue qu'une fois les deux connexions vraiment fermées.
        await asyncio.gather(*(shut(w) for w in (writer, out) if w))
        if kind:
            count[kind] -= 1


async def main():
    listen, pool, node = map(int, sys.argv[1:4])
    ports = {"pool": pool, "node": node}
    server = await asyncio.start_server(
        lambda r, w: serve(r, w, ports), "127.0.0.1", listen, limit=65536)
    print(f"127.0.0.1:{listen} : pool {pool}, nœud {node}", flush=True)
    for s in (signal.SIGTERM, signal.SIGINT):
        asyncio.get_running_loop().add_signal_handler(s, stopping.set)
    await stopping.wait()
    server.close()


if __name__ == "__main__":
    asyncio.run(main())
