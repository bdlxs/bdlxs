"""python3 research/sim/hidden.py : protections contre un bloc (ou une chaîne) publié tard.

Même modèle que rescue.py. Un nœud voit la chaîne honnête en direct, puis reçoit une autre branche.
Chaque protection décide s'il l'accepte quand elle a plus de travail que la sienne.
"""

import random
from multiprocessing import Pool

import rescue
from rescue import HOUR, Chain, Rule, last

RETAINED = "… hausse ×1,2, croissantes, 2 min"
MIN = 60


class Offer:
    """Branche reçue : date et arrivée de son premier bloc, travail depuis la séparation."""

    def __init__(self, chain, fork, first_time, work, alone=False):
        self.depth = chain.tip.h - fork.h
        self.mine, self.work = chain.tip.total - fork.total, work
        self.late = chain.now - first_time
        self.age = chain.now - fork.t
        # Depuis quand ce nœud a vu son propre premier bloc après la séparation.
        own = last(chain.tip, self.depth)
        self.seen = chain.now - own[-1].seen if own else 0
        self.alone = alone  # ce nœud était sans aucun pair pendant la séparation


def mess(o):
    """Ethereum Classic (ECBP-1100) : travail exigé jusqu'à 31 fois plus grand après 7 h."""
    u = min(o.age / 25132, 1)
    return o.work > o.mine * (1 + 30 * (3 * u * u - 2 * u**3))


POLICIES = {
    "Aucune": lambda o: True,
    "Travail ×31 (Ethereum Classic)": mess,
    "Jamais plus de 10 blocs": lambda o: o.depth <= 10,
    "Jamais plus de 60 blocs": lambda o: o.depth <= 60,
    "Daté de plus de 2 h": lambda o: o.late <= 2 * HOUR,
    "Séparation vue depuis 30 min": lambda o: o.seen <= 30 * MIN,
    "Séparation vue depuis 1 h": lambda o: o.seen <= HOUR,
    "Séparation vue depuis 2 h": lambda o: o.seen <= 2 * HOUR,
    "Séparation vue depuis 2 h, sauf nœud isolé": lambda o: o.alone or o.seen <= 2 * HOUR,
}


def accepts(o):
    return [o.work > o.mine and p(o) for p in POLICIES.values()]


def secret(farm, wait, seed, rule=None):
    """La ferme mine 1 h, garde un dernier bloc et s'en va ; il est publié `wait` s plus tard.
    Blocs effacés sous chaque protection."""
    c = Chain(rule or rescue.RULES[RETAINED], seed)
    c.run(HOUR, [("h", 1, c.honest), ("farm", farm, c.honest)])
    fork, start = c.tip, c.since(0)
    t = max(int(c.now), c.low(fork))
    w = c.work(fork, t)
    c.now += w * 60 / farm
    c.run(c.now + wait, [("h", 1, c.honest)])
    o = Offer(c, fork, t, w)
    return [o.depth * a for a in accepts(o)], len(start), o.depth


def comeback(farm, wait, seed, rule=None):
    """Réseau normal ; une ferme refait en secret les `wait` dernières secondes, avec des dates
    régulières. Blocs effacés, et secondes de ferme nécessaires."""
    c = Chain(rule or rescue.RULES[RETAINED], seed)
    c.run(3 * HOUR + wait, [("h", 1, c.honest)])
    fork = c.tip
    while fork.t > c.now - wait:
        fork = fork.p
    p, work, mine = fork, 0, c.tip.total - fork.total
    first = None
    while work <= mine:
        t = max(p.t + 1, min(p.t + 45, int(c.now)))
        if t > c.now + c.r.future:
            return None
        w = c.work(p, t)
        p = rescue.Block(p, t, w, "farm", c.now)
        first = first or t
        work += w
    o = Offer(c, fork, first, work)
    return [o.depth * a for a in accepts(o)], work * 60 / farm


def fresh(farm, wait, seed):
    """La ferme repart d'un bloc vieux de `wait` s, mais date ses blocs de maintenant : le contrôle
    des dates ne voit rien. Blocs effacés, et secondes de ferme nécessaires."""
    c = Chain(rescue.RULES[RETAINED], seed)
    c.run(3 * HOUR + wait, [("h", 1, c.honest)])
    fork = c.tip
    while fork.t > c.now - wait:
        fork = fork.p
    p, work, start, first = fork, 0, c.now, None
    while work <= c.tip.total - fork.total:
        t = max(p.t + 1, int(c.now))
        if t > c.now + c.r.future:
            c.run(t - c.r.future, [("h", 1, c.honest)])  # la ferme attend, le réseau continue
        w = c.work(p, t)
        c.run(c.now + w * 60 / farm, [("h", 1, c.honest)])
        p = rescue.Block(p, t, w, "farm", c.now)
        first = first or t
        work += w
    o = Offer(c, fork, first, work)
    return [o.depth * a for a in accepts(o)], c.now - start


def split(part, wait, seed, alone):
    """Réseau coupé en deux pendant `wait` s : True si les deux moitiés restent séparées."""
    sides = []
    for i, rate in enumerate((part, 1 - part)):
        c = Chain(rescue.RULES[RETAINED], seed)
        c.run(2 * HOUR, [("h", 1, c.honest)])  # même passé des deux côtés
        fork = c.tip
        c.rng = random.Random(1000 * seed + i)
        c.run(2 * HOUR + wait, [("h", rate, c.honest)])
        sides.append((c, fork, last(c.tip, c.tip.h - fork.h)))
    if not sides[0][2] or not sides[1][2]:
        return [False] * len(POLICIES)
    works = [c.tip.total - f.total for c, f, _ in sides]
    weak = works[0] > works[1]  # le côté le plus faible doit changer de chaîne
    c, fork, _ = sides[weak]
    first = sides[not weak][2][-1]
    o = Offer(c, fork, first.t, works[not weak], alone and weak == 0)
    return [not a for a in accepts(o)]


def misled(seed):
    """Heures pendant lesquelles un nœud neuf choisirait encore la chaîne au bloc secret."""
    c = Chain(rescue.RULES[RETAINED], seed)
    c.run(HOUR, [("h", 1, c.honest), ("farm", 18000, c.honest)])
    goal = c.tip.total + c.work(c.tip, max(int(c.now), c.low(c.tip)))
    left = c.now
    c.run(left + 20 * 24 * HOUR, [("h", 1, c.honest)], lambda c: c.tip.total > goal)
    return (c.now - left) / HOUR


OTHERS = {
    "ASERT, hausse limitée, secours (branche)": rescue.RULES[RETAINED],
    "LWMA (actuel)": Rule("lwma", None),
    "ASERT sans secours": Rule("asert", None, mono=True, future=120),
    "Branche + difficulté plafonnée à 64 fois la normale": Rule(
        "asert", rise=1.2, mono=True, future=120, ceil=64
    ),
}


def other(name, wait, seed):
    r = OTHERS[name]
    if r.ceil:  # la ferme trouverait des dizaines de milliers de blocs : 1 h suffit à compter
        c = Chain(r, seed)
        c.run(HOUR, [("farm", 18000, c.honest)], lambda c: c.tip.h > 20000)
        return None, (c.tip.h - 61) * HOUR / min(c.now, HOUR), None
    return secret(18000, wait, seed, r)


def task(j):
    return globals()[j[0]](*j[1:])


def main():
    n = 12
    waits = [10 * MIN, 30 * MIN, HOUR, 2 * HOUR, 6 * HOUR, 12 * HOUR, 48 * HOUR]
    cuts = [10 * MIN, 45 * MIN, 90 * MIN, 3 * HOUR, 12 * HOUR]
    jobs = {}
    for f in (18000, 900):
        for w in waits:
            jobs["secret", f, w] = [("secret", f, w, s) for s in range(n)]
    for w in waits:
        jobs["back", w] = [("comeback", 18000, w, s) for s in range(n)]
        jobs["fresh", w] = [("fresh", 18000, w, s) for s in range(n)]
        jobs["today", w] = [("comeback", 18000, w, s, OTHERS["LWMA (actuel)"]) for s in range(n)]
    for part, alone in ((0.5, False), (0.1, True)):
        for w in cuts:
            jobs["split", part, w] = [("split", part, w, s, alone) for s in range(40)]
    jobs["misled"] = [("misled", s) for s in range(n)]
    for o in OTHERS:
        jobs["other", o] = [("other", o, 48 * HOUR, s) for s in range(12)]
    flat = [j for v in jobs.values() for j in v]
    with Pool(8) as pool:
        res = iter(pool.map(task, flat, chunksize=1))
    got = {k: [next(res) for _ in v] for k, v in jobs.items()}
    name = lambda w: f"{w // 60} min" if w < HOUR else f"{w / HOUR:g} h"
    row = lambda *x: print("| " + " | ".join(map(str, x)) + " |")

    def table(title, cols):
        cols = list(cols)
        print(f"\n{title}\n")
        row("Protection", *cols)
        print("|---|" + "---:|" * len(cols))

    print("# Protections contre le bloc caché\n\nCommande : `python3 research/sim/hidden.py`.")
    for f in (18000, 900):
        table(
            f"Blocs honnêtes effacés (moyenne) par un bloc gardé secret, ferme {f} fois plus forte "
            "que le réseau, selon l'attente avant publication :",
            map(name, waits),
        )
        for i, p in enumerate(POLICIES):
            row(p, *(f"{sum(x[0][i] for x in got['secret', f, w]) / n:.0f}" for w in waits))
    table(
        "Blocs effacés par une ferme de 20 PH/s qui revient et refait en secret la fin de la chaîne :",
        map(name, waits),
    )
    for i, p in enumerate(POLICIES):
        row(p, *(f"{sum(x[0][i] for x in got['back', w] if x) / n:.0f}" for w in waits))
    row("*Secondes de ferme*", *(f"{sum(x[1] for x in got['back', w] if x) / n:.1f}" for w in waits))
    for part, title in (
        (0.5, "Réseau coupé en deux moitiés : risque de rester séparé après la panne, selon sa durée :"),
        (0.1, "Un seul mineur (10 % de la puissance) isolé d'Internet : même risque :"),
    ):
        table(title, map(name, cuts))
        for i, p in enumerate(POLICIES):
            row(p, *(f"{sum(x[i] for x in got['split', part, w]) / 40:.0%}" for w in cuts))
    table("La même ferme, qui date ses blocs de maintenant :", map(name, waits))
    for i, p in enumerate(POLICIES):
        row(p, *(f"{sum(x[0][i] for x in got['fresh', w]) / n:.0f}" for w in waits))
    row("*Secondes de ferme*", *(f"{sum(x[1] for x in got['fresh', w]) / n:.0f}" for w in waits))
    table(
        "La même ferme contre la règle actuelle du réseau principal (LWMA) :", map(name, waits)
    )
    row("Aucune", *(f"{sum(x[0][0] for x in got['today', w] if x) / n:.0f}" for w in waits))
    row("*Secondes de ferme*", *(f"{sum(x[1] for x in got['today', w] if x) / n:.1f}" for w in waits))
    m = got["misled"]
    print("\nUn nœud neuf, qui n'a rien vu en direct, choisirait la chaîne au bloc secret pendant")
    print(f"{sum(m) / n:.0f} h en moyenne ({min(m):.0f} à {max(m):.0f} h) après le départ de la ferme.")
    print("\nAutres règles de difficulté, sans protection (bloc publié après 48 h) :\n")
    row("Règle", "Blocs pris par la ferme en 1 h", "Blocs honnêtes en 48 h", "Effacés")
    print("|---|---:|---:|---:|")
    for o in OTHERS:
        x = got["other", o]
        blocks = f"{sum(y[1] for y in x) / 12:.0f}"
        if x[0][0] is None:
            row(o, blocks, "—", "—")
        else:
            row(o, blocks, f"{sum(y[2] for y in x) / 12:.0f}", f"{sum(y[0][0] for y in x) / 12:.0f}")


if __name__ == "__main__":
    main()
