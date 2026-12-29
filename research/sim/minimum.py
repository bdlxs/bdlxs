"""Simule le minimum SHA-256d du réseau principal, avec des blocs RandomX."""

import math
import random
from statistics import median
from types import SimpleNamespace
from typing import NamedTuple

from rules import TWO256, Asert, Rescue, capped, from_compact, rounded

FIRST, CPU, EASED, END = 10_000, 10_100, 10_300, 10_700
HOUR = 3600
OLD_LIMIT = from_compact(0x1A01AD7D)
NEW_LIMIT = from_compact(0x1B00A7C5)
RX_LIMIT = from_compact(0x1F080000)
RX_RATE = 5_000
SEEDS = range(20261229, 20261241)
RESCUE = Rescue(1200, 600)


class Block(NamedTuple):
    time: int
    target: int
    rx: bool
    found: float


def base_target(target, parent, late, half_life, limit):
    history = SimpleNamespace(anchor_target=target, anchor_time=0, count=0, times=[late])
    return capped(Asert(60, half_life, limit).target(history), parent, limit)


def rescue_target(base, elapsed, limit):
    return rounded(min(limit, base << min(255, RESCUE.doublings(elapsed))))


class Job(NamedTuple):
    base: int
    since: int
    limit: int

    def at(self, stamp):
        elapsed = stamp - self.since
        target = rescue_target(self.base, elapsed, self.limit)
        if target == self.limit:
            return target, math.inf
        steps = RESCUE.doublings(elapsed)
        next_step = 1201 if steps == 0 else 1200 + steps * 600
        return target, self.since + next_step


def jobs(chain, sha, eased):
    # chain[0] est le bloc 9 999. sha garde les deux derniers blocs SHA-256d.
    height = FIRST - 1 + len(chain)
    parent, before = sha[-1], sha[-2]
    limit = NEW_LIMIT if eased and height >= EASED else OLD_LIMIT
    base = base_target(parent.target, parent.target, parent.time - before.time - 60, 3600, limit)
    sha_job = Job(base, parent.time, limit)
    if height < CPU or chain[-1].rx:
        return sha_job, None

    floor = max(CPU - FIRST, len(chain) - 1 - 60)
    recent = [i for i in range(len(chain) - 1, floor, -1) if chain[i].rx]
    if not recent:
        return sha_job, Job(RX_LIMIT, parent.time, RX_LIMIT)
    i = recent[0]
    start = recent[1] + 1 if len(recent) > 1 else floor
    last = chain[i]
    base = base_target(last.target, last.target, last.time - chain[start].time - 60, 600, RX_LIMIT)
    return sha_job, Job(base, chain[i + 1].time, RX_LIMIT)


def sha_rate(now, ths):
    if ths is not None:
        return ths * 1e12, math.inf
    cycle = math.floor(now / (4 * HOUR)) * (4 * HOUR)
    if now < cycle + HOUR:
        return 1020e12, cycle + HOUR
    return 20e12, cycle + 4 * HOUR


def simulate(ths, eased, seed):
    rng = random.Random(seed)
    chain = [Block(-60, OLD_LIMIT, False, -60), Block(0, OLD_LIMIT, False, 0)]
    sha = chain.copy()
    now = 0.0
    while len(chain) <= END - FIRST + 1:
        sha_job, rx_job = jobs(chain, sha, eased)
        earliest = chain[-1].time + 1
        now = max(now, earliest - 120)
        draw = rng.expovariate(1)
        while True:
            stamp = max(earliest, math.floor(now))
            sha_target, sha_switch = sha_job.at(stamp)
            rx_target, rx_switch = rx_job.at(stamp) if rx_job else (0, math.inf)
            hashes, rate_switch = sha_rate(now, ths)
            sha_lambda = hashes * (sha_target + 1) / TWO256
            rx_lambda = RX_RATE * (rx_target + 1) / TWO256 if rx_job else 0
            rate = sha_lambda + rx_lambda
            switch = min(sha_switch, rx_switch, rate_switch)
            mass = (switch - now) * rate
            if draw < mass:
                now += draw / rate
                is_rx = rng.random() * rate < rx_lambda
                target = rx_target if is_rx else sha_target
                block = Block(max(earliest, math.floor(now)), target, is_rx, now)
                chain.append(block)
                if not is_rx:
                    sha = [sha[-1], block]
                break
            draw -= mass
            now = switch
    return chain


def main():
    print("# Minimum SHA-256d au bloc 10 300\n")
    print("Commande : `python3 research/sim/minimum.py`.\n")
    print("Simulation des blocs 10 000 à 10 700 sur une branche, sans latence.")
    print("Le bloc 10 000 part à l'heure zéro au minimum historique, avec un parent 60 s plus tôt.")
    rx_rate = f"{RX_RATE:,}".replace(",", " ")
    print(f"RandomX : {rx_rate} H/s dès le bloc 10 100, avec les tours et le secours du nœud.")
    print("Dates honnêtes à la seconde, au moins une seconde après le parent.")
    print("Le tirage change de taux à chaque palier de secours et changement de puissance.")
    print(f"Chaque ligne agrège {len(SEEDS)} tirages (graines {SEEDS.start} à {SEEDS.stop - 1}).")
    print("Les intervalles ont leurs deux bornes dans les blocs 10 300 à 10 700.")
    print("Le 95e centile est celui du rang supérieur. La dernière colonne donne la médiane des durées.")
    print("Les résultats dépendent de la puissance RandomX supposée et des conditions initiales.\n")
    print("| Puissance SHA-256d | Minimum | Médiane (min) | P95 (min) | Maximum (min) | 10 300 → 10 700 (h) |")
    print("|---|---:|---:|---:|---:|---:|")
    for ths, label in [(14, "14 TH/s"), (23, "23 TH/s"), (1000, "1 000 TH/s"),
                       (None, "20 TH/s + 1 000 TH/s (1 h sur 4)")]:
        for eased in (False, True):
            gaps, durations = [], []
            for seed in SEEDS:
                chain = simulate(ths, eased, seed)[EASED - FIRST + 1:]
                sha = [block.found for block in chain if not block.rx]
                gaps.extend((b - a) / 60 for a, b in zip(sha, sha[1:]))
                durations.append((chain[-1].found - chain[0].found) / HOUR)
            gaps.sort()
            p95 = gaps[math.ceil(0.95 * len(gaps)) - 1]
            limit = "100 000" if eased else "10 000 000"
            print(f"| {label} | {limit} | {median(gaps):.2f} | {p95:.2f} | {gaps[-1]:.2f} | {median(durations):.2f} |")
    print()
    print("Vérification : `test_sim.py` relit les mêmes vecteurs ASERT, plafond de hausse et secours")
    print("que le test Rust `asert_matches_the_simulator`. Les trajectoires sont des tirages synthétiques.")


if __name__ == "__main__":
    main()
