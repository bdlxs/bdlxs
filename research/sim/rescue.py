"""python3 research/sim/rescue.py : compare des variantes du secours, avec des blocs concurrents.

Modèle en arbre et en nombres flottants : difficulté 1 = un bloc par minute pour le réseau normal
(1,1 TH/s). Pas de délai de réseau. Le tricheur prend à chaque instant l'action la moins chère :
prolonger la pointe ou la remplacer par un voisin de plus de travail.
"""

import math
import random
import sys
from multiprocessing import Pool

HOUR, FLOOR = 3600, 1 / 13970


class Rule:
    def __init__(self, base, start=1200, step=600, rise=None, mono=False, future=600, ceil=None):
        """`rise` : hausse maximale de la difficulté d'un bloc au suivant. `mono` : chaque bloc
        doit être daté après son parent (sinon : après la médiane des 11 derniers).
        `future` : avance permise sur l'horloge. `ceil` : difficulté maximale."""
        self.base, self.start, self.step, self.rise = base, start, step, rise
        self.mono, self.future, self.ceil = mono, future, ceil


# « … » : la règle de la branche `asert-regtest`, avec ce changement.
RULES = {
    "LWMA (actuel)": Rule("lwma", None),
    "ASERT + secours (branche)": Rule("asert"),
    "… dates croissantes": Rule("asert", mono=True),
    "… palier de 20 min": Rule("asert", step=1200),
    "… avance de 2 min": Rule("asert", future=120),
    "… hausse ×2": Rule("asert", rise=2),
    "… hausse ×2, dates croissantes": Rule("asert", rise=2, mono=True),
    "… hausse ×1,2, dates croissantes": Rule("asert", rise=1.2, mono=True),
    "… hausse ×1,2, croissantes, 2 min": Rule("asert", rise=1.2, mono=True, future=120),
    "… hausse ×1,05, croissantes, 2 min": Rule("asert", rise=1.05, mono=True, future=120),
    "LWMA + secours, dates croissantes": Rule("lwma", mono=True),
}


class Block:
    __slots__ = ("p", "h", "t", "w", "total", "who", "seen", "base", "low")

    def __init__(self, p, t, w, who, seen):
        self.p, self.t, self.w, self.who, self.seen = p, t, w, who, seen
        self.h, self.total = (p.h + 1, p.total + w) if p else (0, 0)
        self.base = self.low = None


def last(b, n):
    out = []
    while b and len(out) < n:
        out.append(b)
        b = b.p
    return out


class Chain:
    def __init__(self, rule, seed):
        self.r, self.rng, self.now, self.reorgs = rule, random.Random(seed), 0.0, 0
        self.tip = Block(None, -61 * 60, 1, "", 0)
        for i in range(61):
            self.tip = Block(self.tip, (i - 60) * 60, 1, "", (i - 60) * 60)

    def base(self, p):
        """Difficulté du bloc qui suit `p`, avant secours."""
        if p.base is None:
            if self.r.base == "asert":
                d = 2 ** ((60 * (p.h - 61) - p.t) / HOUR)
            else:
                b = last(p, 61)[::-1]
                prev, weighted = b[0].t, 0
                for j, x in enumerate(b[1:]):
                    this = max(x.t, prev + 1)
                    weighted += min(this - prev, 360) * (j + 1)
                    prev = this
                d = 60 * 61 * 30 / weighted / (sum(1 / x.w for x in b[1:]) / 60)
            if self.r.rise:
                d = min(d, p.w * self.r.rise)
            if self.r.ceil:
                d = min(d, self.r.ceil)
            p.base = max(d, FLOOR)
        return p.base

    def low(self, p):
        """Date la plus ancienne permise après `p`."""
        if p.low is None:
            p.low = (p.t if self.r.mono else sorted(x.t for x in last(p, 11))[5]) + 1
        return p.low

    def steps(self, elapsed):
        if self.r.start is None or elapsed <= self.r.start:
            return 0
        return 1 + int((elapsed - self.r.start) // self.r.step)

    def work(self, p, t):
        return max(self.base(p) / 2 ** min(200, self.steps(t - p.t)), FLOOR)

    def honest(self):
        t = max(int(self.now), self.low(self.tip))
        return self.work(self.tip, t), self.tip, t

    def cheat(self, how):
        """Action la moins chère : (travail, parent, date)."""
        tip, top = self.tip, int(self.now) + (self.r.future if "f" in how else 0)
        t = max(top, self.low(tip))
        best = self.work(tip, t), tip, t
        if "u" in how and tip.who == "h" and self.r.start is not None:
            p = tip.p
            for k in range(self.steps(tip.t - p.t)):  # paliers plus tôt que celui de la pointe
                t = p.t + (self.r.start if k == 0 else self.r.start + k * self.r.step - 1)
                w = self.work(p, t)
                if self.low(p) <= t <= top and tip.w < w < best[0]:
                    best = w, p, t
        return best

    def liar(self, how):
        """Mineur qui ment pour créer trop de blocs : au plus tôt, sauf un bloc sur N, ou sauf
        quand dater au plus tard déclenche le secours (`abuse`)."""
        p, top = self.tip, int(self.now) + self.r.future
        if how == "abuse":
            late = self.steps(top - p.t) > 0
        else:
            late = p.h % int(how) == 0
        t = max(self.low(p), top if late else 0)
        return self.work(p, t), p, t

    def run(self, end, miners, stop=None):
        """`miners` : (nom, puissance, action)."""
        while self.now < end and not (stop and stop(self)):
            acts = [(name, rate / 60 / a[0], a) for name, rate, act in miners for a in [act()]]
            total = sum(x[1] for x in acts)
            # Les choix sont refaits au moins toutes les 10 s.
            dt = self.rng.expovariate(total)
            if dt > 10:
                self.now += 10
                continue
            self.now += dt
            x = self.rng.random() * total
            for name, rate, (w, p, t) in acts:
                x -= rate
                if x <= 0:
                    break
            if t > self.now + self.r.future:
                continue  # trop loin dans le futur : à redater
            b = Block(p, t, w, name, self.now)
            if b.total > self.tip.total:
                self.reorgs += p is not self.tip
                self.tip = b

    def since(self, start):
        out, b = [], self.tip
        while b and b.seen > start:
            out.append(b)
            b = b.p
        return out[::-1]


def after_farm(rule, how, part, seed, hours=12):
    """Ferme de 20 PH/s pendant 1 h, puis réseau normal dont `part` triche."""
    c = Chain(RULES[rule], seed)
    c.run(HOUR, [("h", 1, c.honest), ("farm", 18000, c.honest)])
    farm = sum(b.who == "farm" for b in c.since(0))
    c.reorgs = 0
    c.run(
        (1 + hours) * HOUR,
        [("h", 1 - part, c.honest)] + ([("c", part, lambda: c.cheat(how))] if part else []),
    )
    b = c.since(HOUR)
    t = [HOUR] + [x.seen for x in b] + [(1 + hours) * HOUR]
    gap = max(y - x for x, y in zip(t, t[1:])) / HOUR
    return farm, gap, len(b), sum(x.who == "c" for x in b), c.reorgs


def steady(rule, how, part, seed):
    c = Chain(RULES[rule], seed)
    c.run(48 * HOUR, [("h", 1 - part, c.honest), ("c", part, lambda: c.cheat(how))])
    b = c.since(0)
    return len(b), sum(x.who == "c" for x in b)


def lies(rule, how, part, seed):
    """Rythme des blocs quand `part` de la puissance ment sur l'heure (plafond : 5)."""
    c = Chain(RULES[rule], seed)
    end = 48 * HOUR
    first = c.tip.h
    c.run(
        end,
        [("h", 1 - part, c.honest), ("c", part, lambda: c.liar(how))][part == 1 :],
        lambda c: c.tip.h - first > 5 * end / 60,
    )
    return (c.tip.h - first) / (c.now / 60)


def returning(rule, seed):
    """Ferme de 20 PH/s qui revient 5 min toutes les 2 h pendant 24 h : sa part, blocs par heure."""
    c = Chain(RULES[rule], seed)
    for i in range(12):
        c.run((2 * i * 60 + 5) * 60, [("h", 1, c.honest), ("farm", 18000, c.honest)])
        c.run(2 * (i + 1) * HOUR, [("h", 1, c.honest)])
    b = c.since(0)
    return len(b) / 24, sum(x.who == "farm" for x in b) / 24


LIES = ("2", "3", "7", "12", "30", "61", "9999999", "abuse")


def task(j):
    f, args = j
    return globals()[f](*args)


def main():
    n = int(sys.argv[1]) if len(sys.argv) > 1 else 24
    jobs = {}
    for r in RULES:
        jobs[r, "base"] = [("after_farm", (r, "", 0, s)) for s in range(n)]
        for how in ("", "u", "f", "uf"):
            jobs[r, "rec", how] = [("after_farm", (r, how, 0.33, s)) for s in range(n)]
            jobs[r, "std", how] = [("steady", (r, how, 0.33, s)) for s in range(max(2, n // 6))]
        for part in (0.6, 1):
            for how in LIES:
                jobs[r, "lie", part, how] = [("lies", (r, how, part, s)) for s in range(2)]
        jobs[r, "ret"] = [("returning", (r, s)) for s in range(max(2, n // 6))]
    flat = [j for v in jobs.values() for j in v]
    order = list(range(len(flat)))
    random.Random(1).shuffle(order)
    with Pool(8) as pool:
        res = dict(zip(order, pool.map(task, [flat[i] for i in order], chunksize=4)))
    got, i = {}, 0
    for k, v in jobs.items():
        got[k] = [res[i + x] for x in range(len(v))]
        i += len(v)
    mean = lambda x: sum(x) / len(x)
    share = lambda x, a, b: sum(y[a] for y in x) / max(1, sum(y[b] for y in x))
    print("# Variantes du secours\n\nCommande : `python3 research/sim/rescue.py`.\n")
    print("Ferme de 20 PH/s pendant 1 h, puis 12 h de réseau normal (720 blocs prévus) :\n")
    print("| Règle | Blocs de la ferme | Plus long trou (h) | Blocs en 12 h |\n|---|---:|---:|---:|")
    for r in RULES:
        x = got[r, "base"]
        print(f"| {r} | {mean([y[0] for y in x]):.0f} | {mean([y[1] for y in x]):.1f} | {mean([y[2] for y in x]):.0f} |")
    print("\nPart des blocs d'un tricheur qui a 33 % de la puissance :\n")
    print("| Règle | Après la ferme : honnête | remplace | date en avance | les deux | Réorg. | Temps normal : honnête | meilleure triche |")
    print("|---|---:|---:|---:|---:|---:|---:|---:|")
    for r in RULES:
        rec = [f"{share(got[r, 'rec', h], 3, 2):.0%}" for h in ("", "u", "f", "uf")]
        std = [share(got[r, "std", h], 1, 0) for h in ("", "u", "f", "uf")]
        print(f"| {r} | {' | '.join(rec)} | {mean([y[4] for y in got[r, 'rec', 'uf']]):.1f} | {std[0]:.0%} | {max(std[1:]):.0%} |")
    print("\nRythme des blocs, au pire des mensonges sur l'heure (1 = normal, calcul arrêté à 5), et ferme")
    print("de 20 PH/s qui revient 5 min toutes les 2 h pendant 24 h :\n")
    print("| Règle | 60 % de menteurs | 100 % | Blocs/h avec la ferme | dont la ferme |\n|---|---:|---:|---:|---:|")
    for r in RULES:
        w = [max(mean(got[r, "lie", p, h]) for h in LIES) for p in (0.6, 1)]
        x = got[r, "ret"]
        print(f"| {r} | {w[0]:.2f} | {w[1]:.2f} | {mean([y[0] for y in x]):.0f} | {mean([y[1] for y in x]):.0f} |")


if __name__ == "__main__":
    main()
