"""Scénarios. Chaque fonction prend (config, ..., graine) et renvoie des mesures."""

import random

from engine import Miner, start
from rules import TWO256, Asert, Lwma, Rescue

SHA = 1.1e12  # un Bitaxe : le réseau d'aujourd'hui
RX = 1e4  # un CPU domestique
HOUR, DAY = 3600, 86400
R = Rescue(1200, 600)

# Option A : SHA-256d seul. Option B : SHA-256d et RandomX, une chance sur deux chacun.
CONFIGS = {
    "A LWMA (actuel)": (Lwma, None, None),
    "A LWMA + secours": (Lwma, R, None),
    "A ASERT 1 h": (1, None, None),
    "A ASERT 1 h + secours": (1, R, None),
    "A ASERT 3 h + secours": (3, R, None),
    "A ASERT 6 h + secours": (6, R, None),
    "B LWMA": (Lwma, None, "geo"),
    "B ASERT 3 h + secours": (3, R, "geo"),
    "B ASERT 3 h + secours, 6 max": (3, R, "geo6"),
}


def chain(config, sha=SHA, rx=RX):
    kind, rescue, multi = CONFIGS[config]
    make = lambda t: Lwma(t) if kind is Lwma else Asert(t, int(kind * HOUR))
    if not multi:
        return start({"sha": make(60)}, {"sha": sha}, rescue=rescue)
    # RandomX : cible la plus facile sans limite pratique (difficulté 1 hash).
    rx_rule = make(120)
    rx_rule.limit = TWO256 >> 1
    return start(
        {"sha": make(120), "rx": rx_rule},
        {"sha": sha, "rx": rx},
        rescue=rescue,
        work="geo",
        max_run=6 if multi == "geo6" else None,
    )


def home(c, sha=SHA, rx=RX):
    return [Miner("maison", "sha", sha)] + ([Miner("cpu", "rx", rx)] if "rx" in c.algos else [])


def pulse(name, algo, rate, a, b):
    return Miner(name, algo, lambda t: rate if a <= t < b else 0.0, [a, b])


def median(v):
    v = sorted(v)
    return v[len(v) // 2]


def spacing_back(times, since):
    """Heures avant que 20 blocs de suite prennent moins de 30 min (20 min visées)."""
    t = [since] + [x for x in times if x >= since]
    for i in range(20, len(t)):
        if t[i] - t[i - 20] <= 1800:
            return (t[i - 20] - since) / HOUR
    return None


def visit(config, rate, seed, algo="sha", stay=HOUR):
    """Une ferme arrive après 1 h, reste `stay`, repart."""
    c = chain(config)
    if algo not in c.algos:
        return None
    a, b = HOUR, HOUR + stay
    c.mine(home(c) + [pulse("ferme", algo, rate, a, b)], b, random.Random(seed))
    during = sum(x[0] >= a for x in c.log)
    taken = sum(x[2] == "ferme" for x in c.log) / max(1, during)
    before = len(c.log)
    done = lambda c: len(c.log) - before >= 600
    c.mine(home(c), b + 1000 * DAY, random.Random(seed + 10**6), done)
    after = [b] + [x[0] for x in c.log[before:]]
    gap = max(y - x for x, y in zip(after, after[1:])) / HOUR
    rush, i = 0, 0
    for j, t in enumerate(after):
        while t - after[i] > HOUR:
            i += 1
        rush = max(rush, j - i)
    return during / (stay / HOUR), taken, gap, spacing_back(after, b), rush


def drop(config, part, seed, algo="sha"):
    """`part` du hashrate d'un algorithme disparaît."""
    c = chain(config)
    if algo not in c.algos:
        return None
    miners = home(c)
    for m in miners:
        if m.algo == algo:
            full = m.rate(0)
            m.rate = lambda t, full=full: full * (1 - part)
    c.mine(miners, 60 * DAY, random.Random(seed), lambda c: len(c.log) >= 400)
    t = [0] + [x[0] for x in c.log] + ([c.now] if len(c.log) < 400 else [])
    return max(y - x for x, y in zip(t, t[1:])) / HOUR, spacing_back([x[0] for x in c.log], 0)


def silent(config, algo, seed):
    """Plus aucun mineur sur un algorithme pendant 3 jours : plus long trou (h), s par bloc."""
    c = chain(config)
    if algo not in c.algos:
        return None
    c.mine([m for m in home(c) if m.algo != algo], 3 * DAY, random.Random(seed))
    t = [0] + [x[0] for x in c.log] + [c.now]
    return max(y - x for x, y in zip(t, t[1:])) / HOUR, 3 * DAY / max(1, len(c.log))


def steady(config, seed):
    """Bruit de la difficulté et régularité, réseau stable pendant 10 jours."""
    c = chain(config)
    c.mine(home(c), 10 * DAY, random.Random(seed))
    d = [x[3] for x in c.log if x[1] == "sha"]
    mean = sum(d) / len(d)
    noise = (sum((x / mean - 1) ** 2 for x in d) / len(d)) ** 0.5
    t = [x[0] for x in c.log]
    gaps = sorted(y - x for x, y in zip(t, t[1:]))
    return 10 * DAY / len(t), noise, gaps[int(len(gaps) * 0.99)] / 60


def stamps(config, mode, part, seed, days=3):
    """Un mineur qui a `part` du SHA-256d triche sur l'heure. Blocs obtenus / blocs prévus
    (arrêt à 5 fois le prévu), et sa part."""
    c = chain(config)
    want = days * DAY / 60
    c.mine(
        [Miner("honnete", "sha", SHA * (1 - part)), Miner("tricheur", "sha", SHA * part, stamp=mode)]
        + ([Miner("cpu", "rx", RX)] if "rx" in c.algos else []),
        days * DAY,
        random.Random(seed),
        lambda c: len(c.log) >= 5 * want,
    )
    return len(c.log) / (c.now / 60), sum(x[2] == "tricheur" for x in c.log) / len(c.log)


def hopper(config, times, seed):
    """Un opportuniste ne mine que si la difficulté est sous la normale. Son rendement par hash
    comparé à celui des mineurs fidèles (1 = aucun avantage)."""
    c = chain(config)
    normal = TWO256 / (c.algos["sha"].targets[-1] + 1)
    on = lambda: TWO256 / (c.algos["sha"].base() + 1) < 1.1 * normal
    rate = lambda t: SHA * times if on() else 0.0
    used, last = 0.0, 0.0
    miners = home(c) + [Miner("opportuniste", "sha", rate)]
    rng = random.Random(seed)
    while c.now < 5 * DAY:
        active, before = on(), c.now
        n = len(c.log)
        c.mine(miners, 5 * DAY, rng, lambda c: len(c.log) > n)
        used += (c.now - before) * SHA * times if active else 0
    won = sum(x[2] == "opportuniste" for x in c.log)
    loyal = sum(x[2] == "maison" for x in c.log)
    t = [x[0] for x in c.log]
    return (won / used) / (loyal / (SHA * c.now)), max(b - a for a, b in zip(t, t[1:])) / HOUR


def attack(config, sha, rx, seed, hours=6, depth=10):
    """Chaîne privée : l'attaquant (en multiples de la puissance honnête) dépasse-t-il la chaîne
    publique, longue d'au moins `depth` blocs, en moins de `hours` ?"""
    base = chain(config)
    public, private = base.fork(), base.fork()
    end = hours * HOUR
    public.mine(home(public), end, random.Random(seed))
    seen = public.log
    foes = [Miner("sha", "sha", SHA * sha)]
    if "rx" in base.algos:
        foes.append(Miner("rx", "rx", RX * rx))
    state = {"i": 0}

    def ahead(c):
        while state["i"] < len(seen) and seen[state["i"]][0] <= c.now:
            state["i"] += 1
        i = state["i"]
        return i >= depth and c.work > seen[i - 1][4]

    private.mine(foes, end, random.Random(seed + 10**6), ahead)
    return ahead(private) and private.now < end, private.now / HOUR


def shares(config, farm_sha, farm_rx, seed):
    """Part des récompenses prise par une ferme installée durablement (mesurée après 3 jours)."""
    c = chain(config)
    m = home(c) + [Miner("ferme", "sha", farm_sha)]
    if "rx" in c.algos:
        m.append(Miner("ferme", "rx", farm_rx))
    c.mine(m, 7 * DAY, random.Random(seed))
    late = [x for x in c.log if x[0] > 3 * DAY]
    return tuple(sum(x[2] == n for x in late) / len(late) for n in ("ferme", "maison", "cpu"))


def identities(n, seed):
    """Une même ferme (moitié du réseau) coupée en `n` identités : sa part totale."""
    c = chain("A ASERT 3 h + secours")
    m = [Miner("maison", "sha", SHA / 2)] + [Miner("ferme", "sha", SHA / 2 / n) for _ in range(n)]
    c.mine(m, 4 * DAY, random.Random(seed))
    return sum(x[2] == "ferme" for x in c.log) / len(c.log)


def selfish(alpha, gamma, seed, rounds=200_000):
    """Minage égoïste (Eyal et Sirer) : revenu relatif d'un mineur qui trouve `alpha` des blocs."""
    r = random.Random(seed)
    lead = foe = good = 0
    fork = False
    for _ in range(rounds):
        mine = r.random() < alpha
        if fork:
            if mine:
                foe += 2
            elif r.random() < gamma:
                foe, good = foe + 1, good + 1
            else:
                good += 2
            fork = False
        elif mine:
            lead += 1
        elif lead == 0:
            good += 1
        elif lead == 1:
            lead, fork = 0, True
        elif lead == 2:
            foe, lead = foe + 2, 0
        else:
            foe, lead = foe + 1, lead - 1
    return foe / (foe + good)
