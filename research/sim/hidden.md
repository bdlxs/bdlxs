# Protections contre le bloc caché

Commande : `python3 research/sim/hidden.py`.

Blocs honnêtes effacés (moyenne) par un bloc gardé secret, ferme 18000 fois plus forte que le réseau, selon l'attente avant publication :

| Protection | 10 min | 30 min | 1 h | 2 h | 6 h | 12 h | 48 h |
|---|---:|---:|---:|---:|---:|---:|---:|
| Aucune | 0 | 0 | 0 | 2 | 23 | 63 | 2095 |
| Travail ×31 (Ethereum Classic) | 0 | 0 | 0 | 2 | 16 | 0 | 0 |
| Jamais plus de 10 blocs | 0 | 0 | 0 | 2 | 0 | 0 | 0 |
| Jamais plus de 60 blocs | 0 | 0 | 0 | 2 | 23 | 19 | 0 |
| Daté de plus de 2 h | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| Séparation vue depuis 30 min | 0 | 0 | 0 | 1 | 0 | 0 | 0 |
| Séparation vue depuis 1 h | 0 | 0 | 0 | 2 | 0 | 0 | 0 |
| Séparation vue depuis 2 h | 0 | 0 | 0 | 2 | 0 | 0 | 0 |
| Séparation vue depuis 2 h, sauf nœud isolé | 0 | 0 | 0 | 2 | 0 | 0 | 0 |

Blocs honnêtes effacés (moyenne) par un bloc gardé secret, ferme 900 fois plus forte que le réseau, selon l'attente avant publication :

| Protection | 10 min | 30 min | 1 h | 2 h | 6 h | 12 h | 48 h |
|---|---:|---:|---:|---:|---:|---:|---:|
| Aucune | 0 | 0 | 0 | 4 | 24 | 0 | 0 |
| Travail ×31 (Ethereum Classic) | 0 | 0 | 0 | 1 | 0 | 0 | 0 |
| Jamais plus de 10 blocs | 0 | 0 | 0 | 4 | 0 | 0 | 0 |
| Jamais plus de 60 blocs | 0 | 0 | 0 | 4 | 24 | 0 | 0 |
| Daté de plus de 2 h | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| Séparation vue depuis 30 min | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| Séparation vue depuis 1 h | 0 | 0 | 0 | 2 | 0 | 0 | 0 |
| Séparation vue depuis 2 h | 0 | 0 | 0 | 4 | 0 | 0 | 0 |
| Séparation vue depuis 2 h, sauf nœud isolé | 0 | 0 | 0 | 4 | 0 | 0 | 0 |

Blocs effacés par une ferme de 20 PH/s qui revient et refait en secret la fin de la chaîne :

| Protection | 10 min | 30 min | 1 h | 2 h | 6 h | 12 h | 48 h |
|---|---:|---:|---:|---:|---:|---:|---:|
| Aucune | 10 | 28 | 56 | 115 | 358 | 720 | 2882 |
| Travail ×31 (Ethereum Classic) | 2 | 0 | 0 | 0 | 0 | 0 | 0 |
| Jamais plus de 10 blocs | 4 | 0 | 0 | 0 | 0 | 0 | 0 |
| Jamais plus de 60 blocs | 10 | 28 | 45 | 0 | 0 | 0 | 0 |
| Daté de plus de 2 h | 10 | 28 | 56 | 68 | 0 | 0 | 0 |
| Séparation vue depuis 30 min | 10 | 28 | 0 | 0 | 0 | 0 | 0 |
| Séparation vue depuis 1 h | 10 | 28 | 56 | 0 | 0 | 0 | 0 |
| Séparation vue depuis 2 h | 10 | 28 | 56 | 115 | 0 | 0 | 0 |
| Séparation vue depuis 2 h, sauf nœud isolé | 10 | 28 | 56 | 115 | 0 | 0 | 0 |
| *Secondes de ferme* | 0.0 | 0.1 | 0.2 | 0.4 | 1.2 | 2.4 | 9.7 |

Réseau coupé en deux moitiés : risque de rester séparé après la panne, selon sa durée :

| Protection | 10 min | 45 min | 1.5 h | 3 h | 12 h |
|---|---:|---:|---:|---:|---:|
| Aucune | 0% | 0% | 0% | 0% | 0% |
| Travail ×31 (Ethereum Classic) | 18% | 98% | 100% | 100% | 100% |
| Jamais plus de 10 blocs | 0% | 100% | 100% | 100% | 100% |
| Jamais plus de 60 blocs | 0% | 0% | 8% | 100% | 100% |
| Daté de plus de 2 h | 0% | 0% | 0% | 100% | 100% |
| Séparation vue depuis 30 min | 0% | 98% | 100% | 100% | 100% |
| Séparation vue depuis 1 h | 0% | 0% | 100% | 100% | 100% |
| Séparation vue depuis 2 h | 0% | 0% | 0% | 100% | 100% |
| Séparation vue depuis 2 h, sauf nœud isolé | 0% | 0% | 0% | 100% | 100% |

Un seul mineur (10 % de la puissance) isolé d'Internet : même risque :

| Protection | 10 min | 45 min | 1.5 h | 3 h | 12 h |
|---|---:|---:|---:|---:|---:|
| Aucune | 0% | 0% | 0% | 0% | 0% |
| Travail ×31 (Ethereum Classic) | 0% | 0% | 0% | 95% | 100% |
| Jamais plus de 10 blocs | 0% | 5% | 88% | 100% | 100% |
| Jamais plus de 60 blocs | 0% | 0% | 0% | 2% | 100% |
| Daté de plus de 2 h | 0% | 0% | 0% | 100% | 100% |
| Séparation vue depuis 30 min | 0% | 75% | 100% | 100% | 100% |
| Séparation vue depuis 1 h | 0% | 0% | 98% | 100% | 100% |
| Séparation vue depuis 2 h | 0% | 0% | 0% | 100% | 100% |
| Séparation vue depuis 2 h, sauf nœud isolé | 0% | 0% | 0% | 0% | 0% |

La même ferme, qui date ses blocs de maintenant :

| Protection | 10 min | 30 min | 1 h | 2 h | 6 h | 12 h | 48 h |
|---|---:|---:|---:|---:|---:|---:|---:|
| Aucune | 11 | 34 | 71 | 144 | 445 | 887 | 3456 |
| Travail ×31 (Ethereum Classic) | 1 | 0 | 0 | 0 | 0 | 0 | 0 |
| Jamais plus de 10 blocs | 2 | 0 | 0 | 0 | 0 | 0 | 0 |
| Jamais plus de 60 blocs | 11 | 34 | 4 | 0 | 0 | 0 | 0 |
| Daté de plus de 2 h | 11 | 34 | 71 | 144 | 445 | 0 | 0 |
| Séparation vue depuis 30 min | 11 | 0 | 0 | 0 | 0 | 0 | 0 |
| Séparation vue depuis 1 h | 11 | 34 | 0 | 0 | 0 | 0 | 0 |
| Séparation vue depuis 2 h | 11 | 34 | 71 | 0 | 0 | 0 | 0 |
| Séparation vue depuis 2 h, sauf nœud isolé | 11 | 34 | 71 | 0 | 0 | 0 | 0 |
| *Secondes de ferme* | 113 | 384 | 862 | 1823 | 5304 | 9847 | 34672 |

La même ferme contre la règle actuelle du réseau principal (LWMA) :

| Protection | 10 min | 30 min | 1 h | 2 h | 6 h | 12 h | 48 h |
|---|---:|---:|---:|---:|---:|---:|---:|
| Aucune | 10 | 28 | 58 | 117 | 358 | 716 | 2863 |
| *Secondes de ferme* | 0.0 | 0.1 | 0.2 | 0.4 | 1.2 | 2.4 | 9.7 |

Un nœud neuf, qui n'a rien vu en direct, choisirait la chaîne au bloc secret pendant
142 h en moyenne (126 à 163 h) après le départ de la ferme.

Autres règles de difficulté, sans protection (bloc publié après 48 h) :

| Règle | Blocs pris par la ferme en 1 h | Blocs honnêtes en 48 h | Effacés |
|---|---:|---:|---:|
| ASERT, hausse limitée, secours (branche) | 842 | 2095 | 2095 |
| LWMA (actuel) | 205 | 1 | 0 |
| ASERT sans secours | 842 | 700 | 0 |
| Branche + difficulté plafonnée à 64 fois la normale | 3720 | — | — |
