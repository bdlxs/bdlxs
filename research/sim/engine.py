"""Moteur : tirage aléatoire des blocs, un ou plusieurs algorithmes, chaîne publique ou privée."""

import copy
import math

from rules import LIMIT, MAX_FUTURE, TWO256

INF = float("inf")


class Algo:
    def __init__(self, rule, target, now, count=70):
        """Passé régulier : `count` blocs à la bonne difficulté, le dernier à `now`."""
        self.rule = rule
        self.times = [now - rule.t * (count - i) for i in range(count + 1)]
        self.targets = [target] * (count + 1)
        self.anchor_time, self.anchor_target, self.count = now, target, 0
        self.cached = None

    def base(self):
        if self.cached is None:
            self.cached = self.rule.target(self)
        return self.cached

    def push(self, time, target):
        self.times.append(time)
        self.targets.append(target)
        del self.times[:-80], self.targets[:-80]
        self.count += 1
        self.cached = None


class Miner:
    """`rate(t)` : hashes par seconde. `stamp` : honest, past (le plus tôt permis),
    future (le plus tard permis), saw7 (six fois past, puis future ; tout nombre) ou abuse (past,
    sauf quand dater au plus tard déclenche la règle de secours)."""

    def __init__(self, name, algo, rate, changes=(), stamp="honest"):
        self.name, self.algo, self.stamp = name, algo, stamp
        self.rate, self.changes = (rate if callable(rate) else lambda t: rate), sorted(changes)


class Chain:
    def __init__(self, algos, rescue=None, work="sum", max_run=None, now=0):
        self.algos, self.rescue, self.work_rule, self.max_run = algos, rescue, work, max_run
        self.recent = [now - 60 * (10 - i) for i in range(11)]
        self.run = (None, 0)
        self.work = 0.0
        self.now = now
        self.log = []  # (heure réelle, algorithme, mineur, difficulté en hashes, travail cumulé)

    def fork(self):
        c = copy.copy(self)
        c.algos = {k: copy.copy(a) for k, a in self.algos.items()}
        for a in c.algos.values():
            a.times, a.targets = a.times[:], a.targets[:]
        c.recent, c.log = self.recent[:], []
        return c

    def target(self, algo, stamp):
        a = self.algos[algo]
        t = a.base()
        if self.rescue:
            t = min(a.rule.limit, t << min(255, self.rescue.doublings(stamp - a.times[-1])))
        return t

    def mode(self, miner, now):
        if miner.stamp.startswith("saw"):
            n = int(miner.stamp[3:])
            return "future" if len(self.log) % n == n - 1 else "past"
        if miner.stamp == "abuse":
            last = self.algos[miner.algo].times[-1]
            on = self.rescue and self.rescue.doublings(int(now) + MAX_FUTURE - last)
            return "future" if on else "past"
        return miner.stamp

    def stamp(self, miner, now):
        earliest = sorted(self.recent)[5] + 1
        mode = self.mode(miner, now)
        if mode == "past":
            return earliest
        t = int(now) + (MAX_FUTURE if mode == "future" else 0)
        return max(t, earliest)

    def next_step(self, miner, now):
        """Prochaine heure à laquelle la cible de secours de ce mineur change."""
        mode = self.mode(miner, now)
        if not self.rescue or (mode == "past" and miner.stamp != "abuse"):
            return INF
        shift = MAX_FUTURE if mode == "future" or miner.stamp == "abuse" else 0
        r, last = self.rescue, self.algos[miner.algo].times[-1]
        n = r.doublings(int(now) + shift - last)
        at = last - shift + r.start + n * r.step + (1 if n == 0 else 0)
        return at if at > now else now + 1

    def allowed(self, algo):
        return not (self.max_run and self.run[0] == algo and self.run[1] >= self.max_run)

    def mine(self, miners, end, rng, stop=None):
        """Mine jusqu'à `end` (secondes) ou jusqu'à ce que `stop(self)` soit vrai."""
        need = rng.expovariate(1)
        while True:
            live = [m for m in miners if self.allowed(m.algo)]
            rates = [
                m.rate(self.now) * (self.target(m.algo, self.stamp(m, self.now)) + 1) / TWO256
                for m in live
            ]
            total = sum(rates)
            until = min(
                [end]
                + [self.next_step(m, self.now) for m, r in zip(live, rates) if r > 0]
                + [c for m in miners for c in m.changes if c > self.now]
            )
            if total <= 0 or self.now + need / total > until:
                need -= (until - self.now) * total
                self.now = until
                if until >= end:
                    return self
                continue
            self.now += need / total
            need = rng.expovariate(1)
            pick = rng.random() * total
            for m, r in zip(live, rates):
                pick -= r
                if pick <= 0:
                    break
            self.append(m)
            if stop and stop(self):
                return self

    def append(self, miner):
        stamp = self.stamp(miner, self.now)
        target = self.target(miner.algo, stamp)
        diff = TWO256 / (target + 1)
        if self.work_rule == "geo":
            # Moyenne géométrique des difficultés demandées à cet instant.
            logs = [
                math.log(diff if k == miner.algo else TWO256 / (self.target(k, stamp) + 1))
                for k in self.algos
            ]
            work = math.exp(sum(logs) / len(logs))
        else:
            work = diff
        self.work += work
        self.algos[miner.algo].push(stamp, target)
        self.recent = self.recent[1:] + [stamp]
        same = self.run[0] == miner.algo
        self.run = (miner.algo, self.run[1] + 1 if same else 1)
        self.log.append((self.now, miner.algo, miner.name, diff, self.work))


def start(rules, rates, **kw):
    """Chaîne à l'équilibre pour les puissances `rates` (par algorithme)."""
    algos = {}
    for k, rule in rules.items():
        algos[k] = Algo(rule, min(rule.limit, int(TWO256 / (rates[k] * rule.t))), 0)
    return Chain(algos, **kw)
