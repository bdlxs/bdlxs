"""python3 research/sim/vectors.py > tests/data/asert_vectors.json : vecteurs pour le nœud Rust."""

import json
import random

from rules import LIMIT, Asert, Rescue, capped, from_compact, to_compact

REGTEST = from_compact(0x207FFFFF)


class Chain:
    pass


def main():
    r, out = random.Random(20261223), []
    for i in range(400):
        limit = REGTEST if i % 4 == 0 else LIMIT
        anchor = to_compact(max(1, limit >> r.randrange(0, 60 if i % 3 else 200)))
        count = r.choice([0, 1, r.randrange(2, 1000), r.randrange(1000, 3_000_000)])
        late = r.choice([0, 1, -1, r.randrange(-90_000, 90_000), r.randrange(-900_000, 900_000)])
        a = Chain()
        a.anchor_time, a.anchor_target, a.count = 1_800_000_000, from_compact(anchor), count
        a.times = [a.anchor_time + 60 * count + late]
        if not 0 < a.times[0] < 2**32:
            continue
        base = Asert(60, 3600, limit).target(a)
        parent = to_compact(max(1, min(limit, base * r.randrange(1, 64) // r.randrange(1, 64))))
        cap = capped(base, from_compact(parent), limit)
        elapsed = r.choice([-50, 0, 1200, 1201, 1799, 1800, 1801, 2400, r.randrange(0, 200_000)])
        eased = min(limit, cap << min(255, Rescue(1200, 600).doublings(elapsed)))
        out.append([to_compact(limit), anchor, count, late, to_compact(base), parent, to_compact(cap), elapsed, to_compact(eased)])
    print("[\n" + ",\n".join(json.dumps(v) for v in out) + "\n]")


main()
