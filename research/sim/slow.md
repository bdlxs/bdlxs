# Un bloc toutes les 7 heures

Commande : `python3 research/sim/slow.py`.

Moyenne de 60 tirages. Passage après un jour ; les mineurs changent au 60e jour. Attendu : 3,4 blocs par jour.

Réglage : demi-vie, attente avant le secours, palier du secours. Écart : difficulté haute / basse (9e / 1er décile).

| Cas | Réglage | Blocs en 10 j | puis en 20 j | 30 derniers j | Plus long trou (j) | Difficulté à la fin | Écart |
|---|---|---:|---:|---:|---:|---:|---:|
| *Attendu* | | *34* | *69* | *103* | | | |
| Puissance stable | tout × 420 | 35 | 68 | 103 | 1.9 | 10 415 406 | 1.1 |
| Puissance stable | 5 j / 3 j / 36 h | 35 | 68 | 104 | 2.0 | 10 388 450 | 1.3 |
| Puissance stable | 3 j / 2 j / 24 h | 35 | 68 | 104 | 2.0 | 10 358 405 | 1.5 |
| Puissance stable | 2 j / 2 j / 24 h | 35 | 68 | 104 | 2.0 | 10 303 547 | 1.7 |
| Puissance stable | 1 j / 2 j / 12 h | 35 | 68 | 103 | 2.2 | 9 972 585 | 2.4 |
| 10 fois plus de mineurs | tout × 420 | 153 | 122 | 105 | 1.8 | 102 801 289 | 1.1 |
| 10 fois plus de mineurs | 5 j / 3 j / 36 h | 86 | 74 | 104 | 2.0 | 103 782 014 | 1.3 |
| 10 fois plus de mineurs | 3 j / 2 j / 24 h | 68 | 70 | 104 | 2.0 | 103 363 622 | 1.5 |
| 10 fois plus de mineurs | 2 j / 2 j / 24 h | 57 | 69 | 104 | 2.0 | 102 440 057 | 1.7 |
| 10 fois plus de mineurs | 1 j / 2 j / 12 h | 46 | 69 | 103 | 2.2 | 99 781 094 | 2.4 |
| 10 fois moins de mineurs | tout × 420 | 4 | 14 | 90 | 6.1 | 1 184 561 | 1.2 |
| 10 fois moins de mineurs | 5 j / 3 j / 36 h | 7 | 43 | 103 | 3.8 | 1 038 621 | 1.3 |
| 10 fois moins de mineurs | 3 j / 2 j / 24 h | 10 | 59 | 104 | 2.9 | 1 035 845 | 1.5 |
| 10 fois moins de mineurs | 2 j / 2 j / 24 h | 14 | 66 | 104 | 2.8 | 1 027 276 | 1.7 |
| 10 fois moins de mineurs | 1 j / 2 j / 12 h | 23 | 68 | 103 | 2.5 | 996 951 | 2.4 |
| Presque plus de mineurs pendant 5 jours | tout × 420 | 21 | 77 | 104 | 5.2 | 10 393 045 | 1.1 |
| Presque plus de mineurs pendant 5 jours | 5 j / 3 j / 36 h | 29 | 74 | 104 | 5.1 | 10 384 729 | 1.3 |
| Presque plus de mineurs pendant 5 jours | 3 j / 2 j / 24 h | 33 | 70 | 104 | 5.0 | 10 363 598 | 1.5 |
| Presque plus de mineurs pendant 5 jours | 2 j / 2 j / 24 h | 34 | 69 | 104 | 5.0 | 10 275 292 | 1.7 |
| Presque plus de mineurs pendant 5 jours | 1 j / 2 j / 12 h | 35 | 68 | 103 | 4.7 | 9 965 225 | 2.4 |
