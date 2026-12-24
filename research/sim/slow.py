"""python3 research/sim/slow.py : passage d'un bloc par minute à un bloc toutes les 10 minutes.

Calculs entiers comme dans le nœud (`rules.py`). Le réseau simulé fait 1,8 TH/s, comme BDLXS le
24/12/2026. La récompense d'un bloc ne change pas.
"""

import random
from multiprocessing import Pool

from rules import LIMIT, Asert, capped, rounded

POWER, HOUR, DAY = 1.8e12, 3600, 86400


class A:
    """Ce que `Asert.target` lit d'une chaîne."""

    def __init__(self, target, time, height):
        self.anchor_target, self.anchor_time, self.anchor_height = target, time, height
        self.times, self.count = [time], 0


def rescue(t, elapsed, k):
    if elapsed <= 1200 * k:
        return t
    return min(LIMIT, rounded(t << 1 + (elapsed - 1200 * k) // (600 * k)))


def run(seed, power, slow, end, k=10):
    """Blocs (date, difficulté) ; `power(t)` en H/s ; passage au bloc `slow`."""
    rng = random.Random(seed)
    start = rounded(int(2**256 / (POWER * 60)))
    a, rule, m, parent, now, h, out = A(start, 0, 0), Asert(60, 3600), 1, start, 0.0, 0, []
    while now < end:
        h += 1
        base = rule.target(a)
        if h == slow:
            m, rule = k, Asert(60 * k, 3600 * k)
            a = A(rounded(base // k), a.times[-1], h - 1)
            base, parent = rule.target(a), rounded(parent // k)
        base, last = capped(base, parent), a.times[-1]
        while True:  # par tranches de 10 s : la puissance et le secours changent avec l'heure
            t = rescue(base, max(0, int(now) - last), m)
            wait = rng.expovariate(max(power(now), 1) * t / 2**256)
            if wait <= 10:
                now += wait
                break
            now += 10
            if now >= end:
                return out
        parent = rescue(base, max(0, int(now) - last), m)
        a.times.append(max(int(now), last + 1))
        a.count += 1
        out.append((now, LIMIT / parent))
    return out


def off(t):
    return POWER / 1000 if 5 * DAY < t < 6 * DAY else POWER


CASES = {
    "Puissance stable": lambda t: POWER,
    "10 fois plus de mineurs au 5e jour": lambda t: POWER * (10 if t > 5 * DAY else 1),
    "10 fois moins de mineurs au 5e jour": lambda t: POWER / (10 if t > 5 * DAY else 1),
    "Presque plus de mineurs pendant le 6e jour": off,
}


def one(job):
    name, slow, seed = job
    b = run(seed, CASES[name], slow, 10 * DAY)
    at = b[slow - 1][0] if slow < len(b) else 5 * DAY
    n = lambda x, y: sum(x < t <= y for t, _ in b)
    late = [5 * DAY] + [t for t, _ in b if t > 5 * DAY] + [10 * DAY]
    gap = max(y - x for x, y in zip(late, late[1:])) / HOUR
    end = sorted(d for t, d in b if t > 9 * DAY)
    return n(at, at + DAY), n(5 * DAY, 6 * DAY), n(9 * DAY, 10 * DAY), gap, end[len(end) // 2]


def main():
    print("# Un bloc toutes les 10 minutes\n\nCommande : `python3 research/sim/slow.py`.\n")
    print("Moyenne de 24 tirages de 10 jours, passage au bloc 1440 (fin du premier jour) :\n")
    print("| Cas | Rythme | Blocs, 24 h après le passage | 6e jour | 10e jour | Plus long trou (h) | Difficulté à la fin |")
    print("|---|---|---:|---:|---:|---:|---:|")
    jobs = [(c, s, i) for c in CASES for s in (10**9, 1440) for i in range(24)]
    with Pool(6) as p:
        got = p.map(one, jobs, chunksize=2)
    for i in range(0, len(jobs), 24):
        m = [sum(x) / 24 for x in zip(*got[i : i + 24])]
        slow = jobs[i][1] == 1440
        print(f"| {jobs[i][0]} | {'10 min' if slow else '1 min'} | {f'{m[0]:.0f}' if slow else '-'} | "
              f"{m[1]:.0f} | {m[2]:.0f} | {m[3]:.1f} | {m[4]:,.0f} |".replace(",", " "))


if __name__ == "__main__":
    main()
