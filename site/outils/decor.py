#!/usr/bin/env python3
"""Dessine le décor du site : un lac de montagne, avec la pièce BDLXS à la place de la lune
(lac-nuit.svg) ou du soleil (lac-jour.svg). À relancer après une retouche : python3 site/outils/decor.py"""
import os, random

W, H, EAU = 1600, 900, 560
B = ("M65 45 H128 L153 70 V91 L137 107 L153 123 V142 L128 167 H65 V137 L88 114 V145 H117 L130 132 "
     "L117 119 H98 V96 H117 L130 83 L117 67 H88 V91 L65 114 Z")
NUIT = dict(ciel=["#040d1f", "#08256b", "#2f8fd8"], crete=["#134aa8", "#0d3580", "#09244f", "#04101f"],
            eau=["#0f4d86", "#07182c", "#07121e"], halo="#9fe2ff", piece="#f3fbff", signe="#10305c", etoiles=True)
JOUR = dict(ciel=["#8fc6ea", "#c3e2f3", "#fdf3dc"], crete=["#a3c6d9", "#77a7bf", "#4b8199", "#2b5b70"],
            eau=["#b9d9e4", "#d9e9ee", "#eef4f6"], halo="#fff6d8", piece="#fffdf4", signe="#3c7288", etoiles=False)


def crete(r, base, ampleur, dents):
    """Ligne de crête : grandes pentes au hasard, puis petites dents d'arbres."""
    pts = [r.uniform(-1, 1) for _ in range(5)]
    force = .55
    while len(pts) < 260:
        n = []
        for a, b in zip(pts, pts[1:]):
            n += [a, (a + b) / 2 + r.uniform(-force, force)]
        pts, force = n + [pts[-1]], force * .5
    pas = W / (len(pts) - 1)
    return [(i * pas, base - ampleur * p + r.uniform(-dents, dents)) for i, p in enumerate(pts)]


def chemin(pts):
    return f"M0 {EAU}" + "".join(f"L{x:.0f} {min(y, EAU):.0f}" for x, y in pts) + f"L{W} {EAU}Z"


def dessin(c):
    r = random.Random(2100)
    g = lambda nom, cs: (f'<linearGradient id="{nom}" x2="0" y2="1">' + "".join(
        f'<stop offset="{i / (len(cs) - 1)}" stop-color="{x}"/>' for i, x in enumerate(cs)) + "</linearGradient>")
    o = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" preserveAspectRatio="xMidYMid slice"><defs>',
         g("c", c["ciel"]), g("e", c["eau"]),
         f'<radialGradient id="h"><stop offset=".3" stop-color="{c["halo"]}" stop-opacity=".75"/>'
         f'<stop offset="1" stop-color="{c["halo"]}" stop-opacity="0"/></radialGradient></defs>',
         f'<path fill="url(#c)" d="M0 0H{W}V{EAU}H0z"/>']
    if c["etoiles"]:
        for _ in range(230):
            y = r.uniform(0, 1) ** 1.5 * 430
            o.append(f'<circle cx="{r.uniform(0, W):.0f}" cy="{y:.0f}" r="{r.uniform(.5, 1.5):.1f}" '
                     f'fill="#fff" opacity="{r.uniform(.25, .9):.1f}"/>')
    r = random.Random(3)
    x, y = 1080, 285
    o.append(f'<circle cx="{x}" cy="{y}" r="250" fill="url(#h)"/>')
    o.append(f'<g transform="translate({x - 121} {y - 121}) scale(1.1)"><circle cx="110" cy="110" r="106" '
             f'fill="{c["piece"]}"/><path d="{B}" fill="{c["signe"]}"/></g>')
    monts = [chemin(crete(r, b, a, d)) for b, a, d in ((400, 95, 2), (450, 80, 4), (492, 62, 6), (530, 42, 8))]
    scene = "".join(f'<path fill="{f}" d="{m}"/>' for f, m in zip(c["crete"], monts))
    o.append(scene)
    # L'eau : les mêmes montagnes retournées, brouillées par des rides.
    o.append(f'<path fill="url(#e)" d="M0 {EAU}H{W}V{H}H0z"/>')
    o.append(f'<g opacity=".5" transform="matrix(1 0 0 -.8 0 {EAU * 1.8})">{scene}</g>')
    for _ in range(150):
        t = r.random()
        yy, l = EAU + 6 + t * 250, r.uniform(40, 240)
        o.append(f'<path stroke="{c["eau"][1]}" stroke-width="{1 + t * 2:.1f}" opacity=".45" '
                 f'd="M{r.uniform(-60, W):.0f} {yy:.0f}h{l:.0f}"/>')
    for _ in range(120):
        t = r.random()
        l = r.uniform(12, 46) * (1 + t)
        o.append(f'<path stroke="{c["piece"]}" stroke-width="{1 + t * 1.5:.1f}" opacity="{.75 - t * .6:.2f}" '
                 f'd="M{x - l / 2 + r.gauss(0, 26 + 46 * t):.0f} {EAU + 4 + t * 240:.0f}h{l:.0f}"/>')
    return "".join(o) + "</svg>\n"


site = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
for nom, couleurs in (("nuit", NUIT), ("jour", JOUR)):
    with open(os.path.join(site, f"lac-{nom}.svg"), "w") as f:
        f.write(dessin(couleurs))
