# Minimum SHA-256d au bloc 10 300

Commande : `python3 research/sim/minimum.py`.

Simulation des blocs 10 000 à 10 700 sur une branche, sans latence.
Le bloc 10 000 part à l'heure zéro au minimum historique, avec un parent 60 s plus tôt.
RandomX : 5 000 H/s dès le bloc 10 100, avec les tours et le secours du nœud.
Dates honnêtes à la seconde, au moins une seconde après le parent.
Le tirage change de taux à chaque palier de secours et changement de puissance.
Chaque ligne agrège 12 tirages (graines 20261229 à 20261240).
Les intervalles ont leurs deux bornes dans les blocs 10 300 à 10 700.
Le 95e centile est celui du rang supérieur. La dernière colonne donne la médiane des durées.
Les résultats dépendent de la puissance RandomX supposée et des conditions initiales.

| Puissance SHA-256d | Minimum | Médiane (min) | P95 (min) | Maximum (min) | 10 300 → 10 700 (h) |
|---|---:|---:|---:|---:|---:|
| 14 TH/s | 10 000 000 | 36.48 | 157.36 | 417.53 | 175.96 |
| 14 TH/s | 100 000 | 0.97 | 4.80 | 41.04 | 7.07 |
| 23 TH/s | 10 000 000 | 21.50 | 94.82 | 254.23 | 106.82 |
| 23 TH/s | 100 000 | 0.95 | 4.74 | 37.97 | 6.90 |
| 1 000 TH/s | 10 000 000 | 0.70 | 2.99 | 8.18 | 4.43 |
| 1 000 TH/s | 100 000 | 0.70 | 2.99 | 8.18 | 4.43 |
| 20 TH/s + 1 000 TH/s (1 h sur 4) | 10 000 000 | 0.62 | 13.73 | 181.53 | 14.44 |
| 20 TH/s + 1 000 TH/s (1 h sur 4) | 100 000 | 0.12 | 3.13 | 54.45 | 3.87 |

Vérification : `test_sim.py` relit les mêmes vecteurs ASERT, plafond de hausse et secours
que le test Rust `asert_matches_the_simulator`. Les trajectoires sont des tirages synthétiques.
