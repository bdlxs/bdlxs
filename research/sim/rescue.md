# Variantes du secours

Commande : `python3 research/sim/rescue.py`.

Ferme de 20 PH/s pendant 1 h, puis 12 h de réseau normal (720 blocs prévus) :

| Règle | Blocs de la ferme | Plus long trou (h) | Blocs en 12 h |
|---|---:|---:|---:|
| LWMA (actuel) | 205 | 11.8 | 0 |
| ASERT + secours (branche) | 848 | 1.7 | 37 |
| … dates croissantes | 849 | 1.7 | 37 |
| … palier de 20 min | 848 | 2.8 | 35 |
| … avance de 2 min | 848 | 1.7 | 37 |
| … hausse ×2 | 848 | 1.7 | 46 |
| … hausse ×2, dates croissantes | 849 | 1.7 | 46 |
| … hausse ×1,2, dates croissantes | 849 | 1.7 | 64 |
| … hausse ×1,2, croissantes, 2 min | 843 | 1.6 | 63 |
| … hausse ×1,05, croissantes, 2 min | 843 | 1.6 | 92 |
| LWMA + secours, dates croissantes | 203 | 1.8 | 37 |

Part des blocs d'un tricheur qui a 33 % de la puissance :

| Règle | Après la ferme : honnête | remplace | date en avance | les deux | Réorg. | Temps normal : honnête | meilleure triche |
|---|---:|---:|---:|---:|---:|---:|---:|
| LWMA (actuel) | 33% | 33% | 33% | 33% | 0.0 | 33% | 33% |
| ASERT + secours (branche) | 34% | 37% | 38% | 40% | 0.9 | 33% | 33% |
| … dates croissantes | 34% | 38% | 38% | 40% | 1.0 | 33% | 33% |
| … palier de 20 min | 34% | 35% | 36% | 37% | 0.5 | 33% | 33% |
| … avance de 2 min | 34% | 37% | 34% | 38% | 1.8 | 33% | 33% |
| … hausse ×2 | 33% | 33% | 39% | 39% | 0.0 | 33% | 33% |
| … hausse ×2, dates croissantes | 34% | 34% | 38% | 38% | 0.0 | 33% | 33% |
| … hausse ×1,2, dates croissantes | 34% | 34% | 36% | 36% | 0.0 | 33% | 33% |
| … hausse ×1,2, croissantes, 2 min | 32% | 32% | 32% | 32% | 0.0 | 33% | 33% |
| … hausse ×1,05, croissantes, 2 min | 32% | 32% | 33% | 33% | 0.0 | 33% | 33% |
| LWMA + secours, dates croissantes | 34% | 40% | 39% | 40% | 1.0 | 33% | 33% |

Rythme des blocs, au pire des mensonges sur l'heure (1 = normal, calcul arrêté à 5), et ferme
de 20 PH/s qui revient 5 min toutes les 2 h pendant 24 h :

| Règle | 60 % de menteurs | 100 % | Blocs/h avec la ferme | dont la ferme |
|---|---:|---:|---:|---:|
| LWMA (actuel) | 0.87 | 0.99 | 11 | 11 |
| ASERT + secours (branche) | 1.00 | 1.01 | 81 | 81 |
| … dates croissantes | 1.00 | 1.00 | 81 | 81 |
| … palier de 20 min | 1.00 | 1.01 | 81 | 81 |
| … avance de 2 min | 1.00 | 1.00 | 81 | 81 |
| … hausse ×2 | 1.00 | 125.51 | 81 | 80 |
| … hausse ×2, dates croissantes | 1.00 | 1.00 | 81 | 80 |
| … hausse ×1,2, dates croissantes | 1.00 | 1.00 | 82 | 80 |
| … hausse ×1,2, croissantes, 2 min | 1.00 | 1.00 | 82 | 80 |
| … hausse ×1,05, croissantes, 2 min | 1.00 | 1.04 | 85 | 84 |
| LWMA + secours, dates croissantes | 0.86 | 0.99 | 26 | 26 |
