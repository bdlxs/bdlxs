"""python3 research/sim/test_sim.py"""

import json
import os
import random
import struct
import unittest

from engine import Miner, start
import hidden
import minimum
import rescue
from scenarios import stamps
from rules import LIMIT, Asert, Lwma, Rescue, from_compact, to_compact

HERE = os.path.dirname(os.path.abspath(__file__))


class Past:
    def __init__(self, times, targets):
        self.times, self.targets = times, targets


class Tests(unittest.TestCase):
    def test_lwma_matches_every_real_header(self):
        with open(os.path.join(HERE, "fixtures/headers.bin"), "rb") as f:
            raw = f.read()
        rows = [struct.unpack("<II", raw[i + 68 : i + 76]) for i in range(0, len(raw), 80)]
        times, targets = [t for t, _ in rows], [from_compact(b) for _, b in rows]
        rule, checked = Lwma(60), 0
        for h in range(61, len(rows)):
            got = to_compact(rule.target(Past(times[:h], targets[:h])))
            self.assertEqual(got, rows[h][1], f"bloc {h}")
            checked += 1
        self.assertEqual(checked, 939)

    def test_asert_schedule(self):
        a = Past([0], [LIMIT >> 40])
        a.anchor_time, a.anchor_target, a.count = 0, LIMIT >> 40, 10
        rule = Asert(60, 3600)
        for late, factor in [(0, 1), (3600, 2), (-3600, 0.5), (1800, 2**0.5)]:
            a.times = [600 + late]
            self.assertAlmostEqual(rule.target(a) / (LIMIT >> 40), factor, places=3)
        a.times = [10**9]
        self.assertEqual(rule.target(a), LIMIT)

    def test_rescue_steps(self):
        r = Rescue(1200, 600)
        self.assertEqual([r.doublings(x) for x in (0, 1200, 1201, 1799, 1800, 2400)], [0, 0, 1, 1, 2, 3])

    def test_minimum_matches_rust_checked_vectors(self):
        path = os.path.join(HERE, "../../tests/data/asert_vectors.json")
        with open(path, encoding="utf-8") as f:
            rows = json.load(f)
        self.assertEqual(len(rows), 400)
        for limit, anchor, _, late, _, parent, cap, elapsed, eased in rows:
            limit, anchor, parent = map(from_compact, (limit, anchor, parent))
            target = minimum.base_target(anchor, parent, late, 3600, limit)
            self.assertEqual(to_compact(target), cap)
            self.assertEqual(to_compact(minimum.rescue_target(target, elapsed, limit)), eased)

    def test_minimum_activates_on_mixed_chain(self):
        old = minimum.simulate(14, False, minimum.SEEDS.start)
        new = minimum.simulate(14, True, minimum.SEEDS.start)
        split = minimum.EASED - minimum.FIRST + 1
        self.assertEqual(old[:split], new[:split])
        self.assertEqual(len(new), minimum.END - minimum.FIRST + 2)
        self.assertTrue(any(b.rx for b in new[split:]))
        self.assertTrue(any(not b.rx and b.target > minimum.OLD_LIMIT for b in new[split:]))
        for h, (prev, curr) in enumerate(zip(new, new[1:]), minimum.FIRST):
            self.assertLess(prev.time, curr.time)
            if curr.rx:
                self.assertGreaterEqual(h, minimum.CPU)
                self.assertFalse(prev.rx)
                self.assertLessEqual(curr.target, minimum.RX_LIMIT)
            else:
                limit = minimum.NEW_LIMIT if h >= minimum.EASED else minimum.OLD_LIMIT
                self.assertLessEqual(curr.target, limit)

    def test_steady_spacing_and_shares(self):
        for rule in (Lwma(60), Asert(60, 3600), Asert(60, 6 * 3600)):
            c = start({"sha": rule}, {"sha": 1e12})
            c.mine([Miner("a", "sha", 7.5e11), Miner("b", "sha", 2.5e11)], 40 * 86400, random.Random(1))
            self.assertAlmostEqual(40 * 86400 / len(c.log), 60, delta=1.5)
            share = sum(m == "b" for _, _, m, _, _ in c.log) / len(c.log)
            self.assertAlmostEqual(share, 0.25, delta=0.01)

    def test_two_algorithms_share_blocks(self):
        rules = {"sha": Asert(120, 3600), "rx": Asert(120, 3600)}
        c = start(rules, {"sha": 1e12, "rx": 1e10}, work="geo")
        c.mine([Miner("a", "sha", 1e14), Miner("b", "rx", 1e10)], 20 * 86400, random.Random(2))
        self.assertAlmostEqual(sum(a == "sha" for _, a, *_ in c.log) / len(c.log), 0.5, delta=0.02)

    def test_same_seed_same_result(self):
        run = lambda: start({"sha": Lwma(60)}, {"sha": 1e12}).mine(
            [Miner("a", "sha", 1e12)], 86400, random.Random(3)
        ).log
        self.assertEqual(run(), run())

    def test_rescue_is_safe_with_asert_but_not_with_lwma(self):
        # Un mineur seul qui ment sur l'heure : LWMA + secours laisse créer trop de pièces.
        for mode in ("past", "future", "saw2", "saw7", "saw30", "abuse"):
            got, _ = stamps("A ASERT 1 h + secours", mode, 1.0, 5)
            self.assertLess(got, 1.05, mode)
        self.assertGreater(stamps("A LWMA + secours", "saw7", 1.0, 5)[0], 5)

    def test_rescue_variants(self):
        now, new = "ASERT + secours (branche)", "… hausse ×1,2, croissantes, 2 min"
        reorgs = lambda rule: sum(rescue.after_farm(rule, "uf", 0.33, s)[4] for s in range(12))
        self.assertGreater(reorgs(now), 0)
        self.assertEqual(reorgs(new), 0)
        # Limiter la hausse sans dates croissantes laisse créer trop de blocs.
        self.assertGreater(max(rescue.lies("… hausse ×2", h, 1, 0) for h in rescue.LIES), 5)
        for h in rescue.LIES:
            self.assertLess(rescue.lies(new, h, 1, 0), 1.05, h)

    def test_late_branch_policy(self):
        names = list(hidden.POLICIES)
        none, late = names.index("Aucune"), names.index("Séparation vue depuis 2 h, sauf nœud isolé")
        got = [hidden.secret(18000, 12 * 3600, s)[0] for s in range(4)]
        self.assertGreater(min(g[none] for g in got), 30)
        self.assertEqual(max(g[late] for g in got), 0)
        # Des dates récentes trompent un contrôle des dates, pas celui de ce que le nœud a vu.
        dated = names.index("Daté de plus de 2 h")
        got = [hidden.fresh(18000, 6 * 3600, s)[0] for s in range(4)]
        self.assertGreater(min(g[dated] for g in got), 100)
        self.assertEqual(max(g[late] for g in got), 0)
        # Un mineur isolé rejoint les autres ; deux grandes moitiés, non.
        self.assertFalse(any(hidden.split(0.1, 12 * 3600, s, True)[late] for s in range(6)))
        self.assertTrue(all(hidden.split(0.5, 12 * 3600, s, False)[late] for s in range(6)))

    def test_run_limit_stops_a_lonely_algorithm(self):
        rules = {"sha": Asert(120, 3600), "rx": Asert(120, 3600)}
        c = start(rules, {"sha": 1e12, "rx": 1e10}, work="geo", max_run=6)
        c.mine([Miner("a", "sha", 1e12)], 10 * 86400, random.Random(4))
        self.assertEqual(len(c.log), 6)


if __name__ == "__main__":
    unittest.main()
