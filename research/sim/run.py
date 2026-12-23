"""python3 research/sim/run.py > research/sim/results.md   (6 processus, environ 1 min)"""

import sys
from multiprocessing import Pool

import scenarios as S

A = [k for k in S.CONFIGS if k[0] == "A"]
ALL = list(S.CONFIGS)
MODES = {
    "past": "Au plus tôt",
    "future": "Au plus tard",
    "saw2": "1 sur 2 au plus tard",
    "saw7": "1 sur 7 au plus tard",
    "saw30": "1 sur 30 au plus tard",
    "abuse": "Force le secours",
}


def call(job):
    name, args = job
    return getattr(S, name)(*args)


def main():
    jobs, slots = [], {}

    def ask(key, name, args, seeds):
        slots[key] = (len(jobs), seeds)
        jobs.extend((name, (*args, s)) for s in range(seeds))

    farms = {"200 TH/s": 200e12, "20 PH/s": 20e15}
    for c in ALL:
        for f, rate in farms.items():
            ask(("visit", c, f), "visit", (c, rate), 24)
        for p in (0.9, 0.99):
            ask(("drop", c, p), "drop", (c, p), 16)
        ask(("steady", c), "steady", (c,), 4)
        for m in MODES:
            for part in (0.6, 1.0):
                ask(("stamps", c, m, part), "stamps", (c, m, part), 3)
        ask(("hopper", c), "hopper", (c, 10), 6)
        ask(("shares", c), "shares", (c, 200e12, 0.0), 4)
        for mult in (0.5, 1.2, 2, 4, 8, 200, 18000):
            ask(("attack", c, mult), "attack", (c, mult, 0), 60)
    for c in ALL:
        if c[0] == "B":
            for pair in ((0, 200), (1.2, 1.2), (4, 1.2), (200, 0.1)):
                ask(("attack2", c, pair), "attack", (c, *pair), 60)
            ask(("shares2", c), "shares", (c, 200e12, 1e6), 4)
            for algo in ("sha", "rx"):
                ask(("silent", c, algo), "silent", (c, algo), 4)
    for n in (1, 10, 100):
        ask(("ids", n), "identities", (n,), 8)
    for a in (0.2, 0.3, 0.4, 0.5):
        for g in (0.0, 0.5):
            ask(("selfish", a, g), "selfish", (a, g), 1)
    with Pool(6) as pool:
        out = pool.map(call, jobs, chunksize=2)

    def got(*key):
        i, n = slots[key]
        return out[i : i + n]

    def med(rows, i):
        v = sorted(1e9 if r[i] is None else r[i] for r in rows)
        x = v[len(v) // 2]
        return "jamais" if x >= 1e9 else f"{x:.1f}" if x < 100 else f"{x:.0f}"

    def avg(rows, i):
        return sum(r[i] for r in rows) / len(rows)

    def table(title, head, rows):
        print(f"\n## {title}\n\n| {' | '.join(head)} |\n|{'---|' * len(head)}")
        for r in rows:
            print(f"| {' | '.join(map(str, r))} |")

    print("# Résultats du simulateur\n\nProduit par `run.py` ; ne pas modifier à la main.")
    print("Réseau : 1,1 TH/s de SHA-256d et, pour B, 10 kH/s de RandomX. Médianes ou moyennes.")
    for f in farms:
        table(
            f"Ferme de {f} pendant 1 h, puis départ",
            ["Règle", "Blocs pendant l'heure", "Part de la ferme", "Plus long trou après (h)",
             "Rythme normal après (h)", "Blocs en 1 h au plus, après"],
            [[c, med(got("visit", c, f), 0), f"{avg(got('visit', c, f), 1):.0%}",
              med(got("visit", c, f), 2), med(got("visit", c, f), 3), med(got("visit", c, f), 4)]
             for c in ALL],
        )
    table(
        "Départ du hashrate SHA-256d",
        ["Règle", "90 % : trou (h)", "90 % : normal (h)", "99 % : trou (h)", "99 % : normal (h)"],
        [[c] + [med(got("drop", c, p), i) for p in (0.9, 0.99) for i in (0, 1)] for c in ALL],
    )
    table(
        "Réseau stable",
        ["Règle", "Secondes par bloc", "Variation de la difficulté", "99 % des blocs en moins de (min)"],
        [[c, f"{avg(got('steady', c), 0):.1f}", f"{avg(got('steady', c), 1):.0%}",
          f"{avg(got('steady', c), 2):.1f}"] for c in ALL],
    )
    for part in (0.6, 1.0):
        table(
            f"Horodatages truqués par {part:.0%} du SHA-256d : rythme des blocs / rythme prévu (1 = normal)",
            ["Règle"] + list(MODES.values()),
            [[c] + [f"{avg(got('stamps', c, m, part), 0):.2f}" for m in MODES] for c in ALL],
        )
    table(
        "Opportuniste (10 fois le réseau, seulement quand c'est facile)",
        ["Règle", "Rendement par hash (1 = fidèle)", "Plus long trou (h)"],
        [[c, f"{avg(got('hopper', c), 0):.2f}", med(got("hopper", c), 1)] for c in ALL],
    )
    mults = (0.5, 1.2, 2, 4, 8, 200, 18000)
    win = lambda rows: f"{sum(bool(r[0]) for r in rows) / len(rows):.0%}"
    table(
        "Chaîne privée sur SHA-256d seul : réussite en 6 h (au moins 10 blocs annulés)",
        ["Règle"] + [f"×{m}" for m in mults],
        [[c] + [win(got("attack", c, m)) for m in mults] for c in ALL],
    )
    pairs = ((0, 200), (1.2, 1.2), (4, 1.2), (200, 0.1))
    b = [c for c in ALL if c[0] == "B"]
    table(
        "Chaîne privée sur les deux algorithmes (SHA, RandomX)",
        ["Règle"] + [f"×{x}, ×{y}" for x, y in pairs],
        [[c] + [win(got("attack2", c, p)) for p in pairs] for c in b],
    )
    table(
        "Plus aucun mineur sur un algorithme pendant 3 jours",
        ["Règle", "SHA-256d absent : trou (h)", "s par bloc", "RandomX absent : trou (h)", "s par bloc"],
        [[c] + [med(got("silent", c, a), i) for a in ("sha", "rx") for i in (0, 1)] for c in b],
    )
    show = lambda r: [f"{avg(r, i):.1%}" for i in range(3)]
    table(
        "Part des récompenses, ferme de 200 TH/s installée",
        ["Règle", "Ferme", "Bitaxe", "CPU"],
        [[c] + show(got("shares", c)) for c in ALL]
        + [[c + ", ferme aussi sur RandomX (1 MH/s)"] + show(got("shares2", c)) for c in b],
    )
    table(
        "Ferme (moitié du réseau) coupée en plusieurs identités",
        ["Identités", "Part des blocs"],
        [[n, f"{sum(got('ids', n)) / 8:.1%}"] for n in (1, 10, 100)],
    )
    table(
        "Minage égoïste : revenu selon la part des blocs trouvés",
        ["Part des blocs", "Revenu, mal connecté", "Revenu, bien connecté"],
        [[f"{a:.0%}"] + [f"{got('selfish', a, g)[0]:.1%}" for g in (0.0, 0.5)] for a in (0.2, 0.3, 0.4, 0.5)],
    )


if __name__ == "__main__":
    sys.exit(main())
