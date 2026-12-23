"""Règles de consensus simulées, en entiers comme dans un nœud.

`Lwma` reproduit `next_bits` de `src/consensus.rs` (vérifié sur les vrais en-têtes de BDLXS par
`test_sim.py`). `Asert` suit aserti3-2d (Bitcoin Cash) avec une demi-vie au choix.
"""

LIMIT = 0xFFFF << 208  # 0x1d00ffff, difficulté 1
TWO256 = 1 << 256
MAX_FUTURE = 600


def to_compact(t):
    size = (t.bit_length() + 7) // 8
    m = t << (8 * (3 - size)) if size <= 3 else t >> (8 * (size - 3))
    if m & 0x800000:
        m >>= 8
        size += 1
    return m | size << 24


def from_compact(bits):
    size, m = bits >> 24, bits & 0x7FFFFF
    return m >> (8 * (3 - size)) if size <= 3 else m << (8 * (size - 3))


def rounded(t):
    """Cible telle qu'elle est écrite dans un en-tête."""
    return from_compact(to_compact(max(1, t)))


class Lwma:
    """LWMA-1 sur `n` blocs du même algorithme."""

    def __init__(self, spacing, n=60, limit=LIMIT):
        self.t, self.n, self.limit = spacing, n, limit
        self.name = "LWMA"

    def target(self, a):
        n, t = self.n, self.t
        k = n * (n + 1) * t // 2
        times, targets = a.times[-n - 1 :], a.targets[-n:]
        prev, weighted, avg = times[0], 0, 0
        for j in range(n):
            this = max(times[j + 1], prev + 1)
            weighted += min(this - prev, 6 * t) * (j + 1)
            prev = this
            avg += targets[j] // n
        return min(self.limit, rounded(min(self.limit, avg // k * max(weighted, 1))))


class Asert:
    """Horaire absolu depuis une ancre : la cible double à chaque `half` secondes de retard."""

    def __init__(self, spacing, half, limit=LIMIT):
        self.t, self.half, self.limit = spacing, half, limit
        self.name = f"ASERT {half / 3600:g} h"

    def target(self, a):
        late = a.times[-1] - a.anchor_time - self.t * a.count
        exp = abs(late << 16) // self.half * (1 if late >= 0 else -1)  # vers zéro
        shifts, frac = exp >> 16, exp & 0xFFFF
        factor = 65536 + (
            (195766423245049 * frac + 971821376 * frac**2 + 5127 * frac**3 + (1 << 47)) >> 48
        )
        if shifts > 240:
            return self.limit
        t = a.anchor_target * factor
        t = t << shifts if shifts >= 0 else t >> -shifts
        return min(self.limit, rounded(t >> 16))


def capped(target, parent, limit=LIMIT):
    """Hausse limitée : la difficulté dépasse d'au plus 20 % celle du parent."""
    return rounded(max(target, min(limit, parent // 6 * 5)))


class Rescue:
    """Secours : si l'en-tête est daté de plus de `start` s après le dernier bloc du même
    algorithme, sa cible double, puis double encore toutes les `step` s."""

    def __init__(self, start, step):
        self.start, self.step = start, step

    def doublings(self, elapsed):
        return 0 if elapsed <= self.start else 1 + int((elapsed - self.start) // self.step)
