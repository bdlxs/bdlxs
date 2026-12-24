"""python3 research/sim/slow.py : passage d'un bloc par minute à un bloc toutes les 7 heures.

Calculs entiers comme dans le nœud (`rules.py`). Le réseau simulé fait 1,8 TH/s, comme BDLXS le
24/12/2026. Plusieurs vitesses de réaction de la difficulté sont comparées.
"""

import random
from multiprocessing import Pool

from rules import LIMIT, Asert, capped, rounded

POWER, HOUR, DAY = 1.8e12, 3600, 86400
SPACING, SLOW, CHANGE, END, RUNS = 7 * HOUR, 1440, 60 * DAY, 180 * DAY, 60
# demi-vie, début du secours, palier du secours
PACES = {
    "tout × 420": (420 * 3600, 420 * 1200, 420 * 600),
    "5 j, 3 j, 36 h": (5 * DAY, 3 * DAY, 36 * HOUR),
    "3 j, 2 j, 24 h": (3 * DAY, 2 * DAY, DAY),
    "2 j, 2 j, 24 h": (2 * DAY, 2 * DAY, DAY),
    "1 j, 2 j, 12 h": (DAY, 2 * DAY, 12 * HOUR),
}


class A:
    """Ce que `Asert.target` lit d'une chaîne."""

    def __init__(self, target, time, height):
        self.anchor_target, self.anchor_time, self.anchor_height = target, time, height
        self.times, self.count = [time], 0


def rescue(t, elapsed, start, step):
    if elapsed <= start:
        return t
    return min(LIMIT, rounded(t << 1 + (elapsed - start) // step))


def run(seed, power, pace):
    """Blocs (date, difficulté) ; `power(t)` en H/s ; passage au bloc `SLOW`."""
    rng = random.Random(seed)
    start = rounded(int(2**256 / (POWER * 60)))
    a, rule, late, parent, now, h, out = A(start, 0, 0), Asert(60, 3600), (1200, 600), start, 0.0, 0, []
    k, tick = SPACING // 60, 10
    while now < END:
        h += 1
        base = rule.target(a)
        if h == SLOW:
            rule, late, tick = Asert(SPACING, pace[0]), pace[1:], 600
            a = A(rounded(base // k), a.times[-1], h - 1)
            base, parent = rule.target(a), rounded(parent // k)
        base, last = capped(base, parent), a.times[-1]
        while True:  # par tranches : la puissance et le secours changent avec l'heure
            t = rescue(base, max(0, int(now) - last), *late)
            wait = rng.expovariate(max(power(now), 1) * t / 2**256)
            if wait <= tick:
                now += wait
                break
            now += tick
            if now >= END:
                return out
        parent = rescue(base, max(0, int(now) - last), *late)
        a.times.append(max(int(now), last + 1))
        a.count += 1
        out.append((now, LIMIT / parent))
    return out


CASES = {
    "Puissance stable": lambda t: POWER,
    "10 fois plus de mineurs": lambda t: POWER * (10 if t > CHANGE else 1),
    "10 fois moins de mineurs": lambda t: POWER / (10 if t > CHANGE else 1),
    "Presque plus de mineurs pendant 5 jours": lambda t: POWER / (1000 if CHANGE < t < CHANGE + 5 * DAY else 1),
}


def one(job):
    name, pace, seed = job
    b = run(seed, CASES[name], PACES[pace])
    n = lambda x, y: sum(CHANGE + x * DAY < t <= CHANGE + y * DAY for t, _ in b)
    late = [CHANGE] + [t for t, _ in b if t > CHANGE] + [END]
    gap = max(y - x for x, y in zip(late, late[1:])) / DAY
    end = sorted(d for t, d in b if t > END - 30 * DAY)
    spread = end[len(end) * 9 // 10] / end[len(end) // 10]
    return n(0, 10), n(10, 30), n(90, 120), gap, end[len(end) // 2], spread


def main():
    print("# Un bloc toutes les 7 heures\n\nCommande : `python3 research/sim/slow.py`.\n")
    print(f"Moyenne de {RUNS} tirages. Passage après un jour ; les mineurs changent au 60e jour. Attendu : 3,4 blocs par jour.\n")
    print("Réglage : demi-vie, attente avant le secours, palier du secours. Écart : difficulté haute / basse (9e / 1er décile).\n")
    print("| Cas | Réglage | Blocs en 10 j | puis en 20 j | 30 derniers j | Plus long trou (j) | Difficulté à la fin | Écart |")
    print("|---|---|---:|---:|---:|---:|---:|---:|")
    jobs = [(c, p, i) for c in CASES for p in PACES for i in range(RUNS)]
    with Pool(6) as p:
        got = p.map(one, jobs, chunksize=4)
    print("| *Attendu* | | *34* | *69* | *103* | | | |")
    for i in range(0, len(jobs), RUNS):
        m = [sum(x) / RUNS for x in zip(*got[i : i + RUNS])]
        print(f"| {jobs[i][0]} | {jobs[i][1].replace(",", " /")} | {m[0]:.0f} | {m[1]:.0f} | {m[2]:.0f} | {m[3]:.1f} | "
              f"{m[4]:,.0f} | {m[5]:.1f} |".replace(",", " "))


if __name__ == "__main__":
    main()
