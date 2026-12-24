#!/usr/bin/env python3
"""Sept jours d'essais sur le réseau de test privé (voir docs/TESTNET_PLAN.md).

    essais.py tick    une fois par minute : relève l'état des deux nœuds, déroule le programme
    essais.py bilan   résumé lisible
    essais.py etat    état du nœud de cette machine (demandé par SSH au mini PC)
    essais.py lien    relie le nœud de cette machine à celui du mini PC ; l'arrêter les sépare

Ne touche qu'aux services dont le nom commence par `bdlxs-test-`.
"""
import asyncio, json, os, socket, statistics, struct, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
STATE, LOG = os.path.join(HERE, "etat.json"), os.path.join(HERE, "journal.jsonl")
HEADERS = os.path.join(HERE, "data", "headers.dat")
HOSTS = ("pc", "mini")
RPC = 59736
# Deux nœuds par machine (service : dossier, port RPC) : un nœud isolé ne rend rien définitif.
NODES = {"noeud": ("data", 59736), "temoin": ("data-temoin", 59756)}
LINK, REMOTE = ("127.0.0.1", 59745), ("192.168.1.22", 59735)
HOUR = 3600
ACTIVATION = 300

# (nom, heures après le début, durée en heures, services arrêtés, services lancés en plus)
MINERS = [("pc", "mineur"), ("mini", "mineur")]
PROGRAMME = [
    ("mineurs arrêtés 3 h", 48, 3, MINERS, []),
    ("nœuds séparés 1 h", 72, 1, [("pc", "tunnel")], []),
    ("nœuds séparés 3 h", 96, 3, [("pc", "tunnel")], []),
    ("arrêt brutal des deux nœuds", 120, 0, [], []),
    ("ferme de passage 1 h", 132, 1, [], [("pc", "ferme")]),
]
WAIT = 1 * HOUR  # temps laissé aux nœuds pour se remettre d'accord
END = 168


def run(host, args):
    if host == "mini":
        args = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "minipc", *args]
    return subprocess.run(args, capture_output=True, text=True, timeout=40)


def service(host, action, name):
    r = run(host, ["systemctl", "--user", *action.split(), f"bdlxs-test-{name}.service"])
    if r.returncode:
        raise RuntimeError(f"{host} {action} {name} : {r.stderr.strip()}")


def rpc(method, params=()):
    body = json.dumps({"id": 1, "method": method, "params": list(params)}).encode()
    with socket.create_connection(("127.0.0.1", RPC), timeout=10) as s:
        s.sendall(b"POST / HTTP/1.1\r\nContent-Length: %d\r\n\r\n" % len(body) + body)
        data = b""
        while chunk := s.recv(65536):
            data += chunk
    answer = json.loads(data.split(b"\r\n\r\n", 1)[1])
    if answer["error"]:
        raise RuntimeError(answer["error"])
    return answer["result"]


def state():
    chains = rpc("getchains")
    tip = next(c for c in chains["chains"] if c["active"])
    last = {str(h): rpc("getblockhash", [h]) for h in range(max(0, tip["height"] - 2), tip["height"] + 1)}
    return {"height": tip["height"], "hash": tip["hash"], "work": tip["work"], "last": last,
            "final": chains["final_height"], "peers": rpc("getconnectioncount")}


def look(host):
    try:
        if host == "pc":
            return state()
        r = run(host, ["python3", "bdlxs-test/essais.py", "etat"])
        return json.loads(r.stdout) if r.returncode == 0 else {"error": r.stderr[-200:]}
    except (OSError, ValueError, RuntimeError, StopIteration, subprocess.TimeoutExpired) as e:
        return {"error": str(e)}


def note(what, **more):
    with open(LOG, "a") as f:
        f.write(json.dumps({"t": int(time.time()), "quoi": what, **more}, ensure_ascii=False) + "\n")


def together(seen):
    """Même chaîne, à deux blocs près."""
    a, b = seen["pc"], seen["mini"]
    if "error" in a or "error" in b:
        return False
    low, high = sorted((a, b), key=lambda x: x["height"])
    return high["last"].get(str(low["height"])) == low["hash"]


def choose(seen):
    """La machine qui a le moins de travail prend la chaîne de l'autre, comme le ferait un humain."""
    light, heavy = sorted(seen, key=lambda h: int(seen[h]["work"], 16))
    folder = HERE if light == "pc" else "/home/bdlxs/bdlxs-test"
    for name, (data, port) in NODES.items():
        r = run(light, [f"{folder}/monnaie", "chain", "choose", seen[heavy]["hash"], "--testnet",
                        "--datadir", f"{folder}/{data}", "--rpc", f"127.0.0.1:{port}"])
        note("choix à la main", machine=light, noeud=name, ok=r.returncode == 0,
             message=(r.stdout + r.stderr)[-300:])


def tick():
    now = time.time()
    seen = {h: look(h) for h in HOSTS}
    if os.path.exists(STATE):
        st = json.load(open(STATE))
    elif not together(seen) or not all(s["height"] and s["peers"] >= 2 for s in seen.values()):
        return print("les deux nœuds ne se sont pas encore rejoints")
    else:
        st = {"debut": now, "etape": 0, "phase": "attente", "depuis": now}
        note("début")
    note("releve", **seen)
    if st["etape"] < len(PROGRAMME):
        name, at, hours, stopped, started = PROGRAMME[st["etape"]]
        if st["phase"] == "attente" and now - st["debut"] >= at * HOUR and together(seen):
            # Enregistré avant d'agir : une coupure ici laisse de quoi tout remettre en marche.
            st.update(phase="en cours", depuis=now)
            save(st)
            note("début d'essai", essai=name, etat=seen)
            for s in stopped:
                service(s[0], "stop", s[1])
            for s in started:
                service(s[0], "start", s[1])
            if hours == 0:
                for host in HOSTS:
                    for name in NODES:
                        service(host, "kill -s KILL", name)
        elif st["phase"] == "en cours" and now - st["depuis"] >= hours * HOUR:
            note("fin de la perturbation", essai=name, heures=round((now - st["depuis"]) / HOUR, 2),
                 etat=seen)
            for s in started:
                service(s[0], "stop", s[1])
            for s in stopped:
                service(s[0], "start", s[1])
            st.update(phase="retour", depuis=now)
        elif st["phase"] == "retour":
            blocks = all(seen[h].get("height", 0) > st.get("hauteur", 1 << 60) for h in seen)
            if together(seen) and blocks:
                note("essai terminé", essai=name, minutes=round((now - st["depuis"]) / 60),
                     a_la_main=st.pop("choisi", False))
                st.update(etape=st["etape"] + 1, phase="attente", depuis=now)
                st.pop("hauteur", None)
            elif "hauteur" not in st and not any("error" in s for s in seen.values()):
                st["hauteur"] = max(s["height"] for s in seen.values())
            elif now - st["depuis"] >= WAIT and not st.get("choisi") and \
                    not any("error" in s for s in seen.values()) and not together(seen):
                choose(seen)
                st["choisi"] = True
    save(st)


def save(st):
    with open(STATE + ".tmp", "w") as f:
        json.dump(st, f)
    os.replace(STATE + ".tmp", STATE)


async def lien():
    async def copy(r, w):
        try:
            while data := await r.read(65536):
                w.write(data)
                await w.drain()
        except OSError:
            pass
        finally:
            w.close()

    async def serve(r, w):
        try:
            rr, ww = await asyncio.wait_for(asyncio.open_connection(*REMOTE), 10)
        except (OSError, asyncio.TimeoutError):
            return w.close()
        await asyncio.gather(copy(r, ww), copy(rr, w))

    async with await asyncio.start_server(serve, *LINK) as server:
        await server.serve_forever()


def bilan():
    if not os.path.exists(LOG):
        return print("Les essais n'ont pas commencé : les deux nœuds ne se sont pas encore rejoints.")
    lines = [json.loads(l) for l in open(LOG)]
    begun = lines[0]["t"]
    marks = [l for l in lines if l["quoi"] != "releve"]
    seen = [l for l in lines if l["quoi"] == "releve"]
    last = seen[-1]
    print(f"Essais commencés il y a {(time.time() - begun) / HOUR:.1f} h sur {END} h")
    for h in HOSTS:
        s = last[h]
        print(f"  {h} : " + (s.get("error") or f"bloc {s['height']}, {s['peers']} voisin, "
                             f"définitif jusqu'au bloc {s['final']}"))
    print("  d'accord :", "oui" if together(last) else "NON")
    raw = open(HEADERS, "rb").read()[8:]
    heads = [struct.unpack("<i32s32sIII", raw[i:i + 80]) for i in range(0, len(raw) // 80 * 80, 80)]
    # Un essai fausse les mesures : ses blocs, et l'heure qui suit, sont laissés de côté.
    busy, start = [], None
    for m in marks:
        if m["quoi"] == "début d'essai":
            start = m["t"]
        elif m["quoi"] == "essai terminé":
            busy.append((start, m["t"] + HOUR))
            start = None
    if start:
        busy.append((start, time.time()))
    quiet = lambda a, b: not any(a < e and b > s for s, e in busy)
    for title, lo, hi in (("ancienne règle", 61, ACTIVATION - 1), ("nouvelle règle", ACTIVATION, 1 << 60)):
        gaps = [heads[i][3] - heads[i - 1][3] for i in range(1, len(heads))
                if lo <= i + 1 <= hi and quiet(heads[i - 1][3], heads[i][3])]
        if gaps:
            print(f"  {title} : {len(gaps)} blocs, {statistics.mean(gaps):.0f} s en moyenne, "
                  f"{max(gaps) / 60:.0f} min au plus")
    if len(heads) >= ACTIVATION:
        print(f"  passage à la nouvelle règle (bloc {ACTIVATION}) : fait")
    else:
        print(f"  passage à la nouvelle règle : au bloc {ACTIVATION}")
    for m in marks[1:]:
        when = time.strftime("%d/%m %H:%M", time.localtime(m["t"]))
        extra = {k: v for k, v in m.items() if k not in ("t", "quoi", "etat")}
        print(f"  {when} {m['quoi']} {extra}")


if __name__ == "__main__":
    {"tick": tick, "bilan": bilan, "etat": lambda: print(json.dumps(state())),
     "lien": lambda: asyncio.run(lien())}[sys.argv[1]]()
