# Un bloc toutes les 10 minutes

Commande : `python3 research/sim/slow.py`.

Moyenne de 24 tirages de 10 jours, passage au bloc 1440 (fin du premier jour) :

| Cas | Rythme | Blocs, 24 h après le passage | 6e jour | 10e jour | Plus long trou (h) | Difficulté à la fin |
|---|---|---:|---:|---:|---:|---:|
| Puissance stable | 1 min | - | 1438 | 1439 | 0.2 | 25 245 |
| Puissance stable | 10 min | 144 | 143 | 144 | 1.2 | 252 114 |
| 10 fois plus de mineurs au 5e jour | 1 min | - | 1636 | 1438 | 0.2 | 252 460 |
| 10 fois plus de mineurs au 5e jour | 10 min | 144 | 325 | 144 | 1.1 | 2 515 073 |
| 10 fois moins de mineurs au 5e jour | 1 min | - | 1239 | 1437 | 0.4 | 2 525 |
| 10 fois moins de mineurs au 5e jour | 10 min | 144 | 30 | 144 | 3.5 | 25 302 |
| Presque plus de mineurs pendant le 6e jour | 1 min | - | 841 | 1438 | 1.1 | 25 231 |
| Presque plus de mineurs pendant le 6e jour | 10 min | 144 | 6 | 145 | 11.0 | 251 469 |
