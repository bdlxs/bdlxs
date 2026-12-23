# Résultats du simulateur

Produit par `run.py` ; ne pas modifier à la main.
Réseau : 1,1 TH/s de SHA-256d et, pour B, 10 kH/s de RandomX. Médianes ou moyennes.

## Ferme de 200 TH/s pendant 1 h, puis départ

| Règle | Blocs pendant l'heure | Part de la ferme | Plus long trou après (h) | Rythme normal après (h) | Blocs en 1 h au plus, après |
|---|---|---|---|---|---|
| A LWMA (actuel) | 159 | 99% | 4.6 | 29.7 | 72.0 |
| A LWMA + secours | 159 | 99% | 0.9 | 8.9 | 73.0 |
| A ASERT 1 h | 455 | 99% | 1.4 | 6.6 | 74.0 |
| A ASERT 1 h + secours | 455 | 99% | 0.7 | 6.9 | 74.0 |
| A ASERT 3 h + secours | 1012 | 99% | 0.7 | 16.1 | 65.0 |
| A ASERT 6 h + secours | 1642 | 99% | 0.6 | 24.7 | 51.0 |
| B LWMA | 153 | 79% | 0.2 | 1.1 | 42.0 |
| B ASERT 3 h + secours | 532 | 94% | 0.2 | 1.1 | 55.0 |
| B ASERT 3 h + secours, 6 max | 202 | 85% | 0.2 | 0.3 | 72.0 |

## Ferme de 20 PH/s pendant 1 h, puis départ

| Règle | Blocs pendant l'heure | Part de la ferme | Plus long trou après (h) | Rythme normal après (h) | Blocs en 1 h au plus, après |
|---|---|---|---|---|---|
| A LWMA (actuel) | 205 | 100% | 420 | 2723 | 72.0 |
| A LWMA + secours | 205 | 100% | 1.8 | 12.8 | 73.0 |
| A ASERT 1 h | 854 | 100% | 120 | 120 | 599 |
| A ASERT 1 h + secours | 854 | 100% | 1.7 | 13.6 | 74.0 |
| A ASERT 3 h + secours | 2203 | 100% | 1.6 | 35.9 | 64.0 |
| A ASERT 6 h + secours | 4013 | 100% | 1.6 | 65.1 | 49.0 |
| B LWMA | 198 | 85% | 0.3 | 1.2 | 41.0 |
| B ASERT 3 h + secours | 1129 | 97% | 0.2 | 1.1 | 45.0 |
| B ASERT 3 h + secours, 6 max | 209 | 86% | 0.2 | 0.4 | 71.0 |

## Départ du hashrate SHA-256d

| Règle | 90 % : trou (h) | 90 % : normal (h) | 99 % : trou (h) | 99 % : normal (h) |
|---|---|---|---|---|
| A LWMA (actuel) | 0.3 | 2.6 | 2.6 | 18.2 |
| A LWMA + secours | 0.3 | 2.5 | 0.8 | 8.0 |
| A ASERT 1 h | 0.4 | 3.4 | 1.6 | 6.7 |
| A ASERT 1 h + secours | 0.3 | 3.5 | 0.7 | 7.0 |
| A ASERT 3 h + secours | 0.4 | 9.4 | 0.8 | 20.1 |
| A ASERT 6 h + secours | 0.5 | 18.6 | 0.9 | 37.8 |
| B LWMA | 0.2 | 0.8 | 0.2 | 1.3 |
| B ASERT 3 h + secours | 0.2 | 0.7 | 0.2 | 1.3 |
| B ASERT 3 h + secours, 6 max | 0.4 | 2.3 | 0.9 | 9.6 |

## Réseau stable

| Règle | Secondes par bloc | Variation de la difficulté | 99 % des blocs en moins de (min) |
|---|---|---|---|
| A LWMA (actuel) | 60.3 | 13% | 4.7 |
| A LWMA + secours | 60.3 | 13% | 4.7 |
| A ASERT 1 h | 60.0 | 8% | 4.6 |
| A ASERT 1 h + secours | 60.0 | 8% | 4.6 |
| A ASERT 3 h + secours | 60.0 | 4% | 4.6 |
| A ASERT 6 h + secours | 60.0 | 3% | 4.6 |
| B LWMA | 60.3 | 13% | 4.7 |
| B ASERT 3 h + secours | 60.0 | 6% | 4.6 |
| B ASERT 3 h + secours, 6 max | 60.0 | 6% | 4.7 |

## Horodatages truqués par 60% du SHA-256d : rythme des blocs / rythme prévu (1 = normal)

| Règle | Au plus tôt | Au plus tard | 1 sur 2 au plus tard | 1 sur 7 au plus tard | 1 sur 30 au plus tard | Force le secours |
|---|---|---|---|---|---|---|
| A LWMA (actuel) | 0.85 | 0.97 | 0.86 | 0.63 | 0.76 | 0.85 |
| A LWMA + secours | 1.07 | 0.97 | 0.93 | 0.83 | 0.95 | 0.87 |
| A ASERT 1 h | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 |
| A ASERT 1 h + secours | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 |
| A ASERT 3 h + secours | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 1.01 |
| A ASERT 6 h + secours | 1.01 | 1.00 | 1.00 | 1.01 | 1.01 | 1.01 |
| B LWMA | 0.97 | 0.99 | 0.97 | 0.95 | 0.96 | 0.97 |
| B ASERT 3 h + secours | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 |
| B ASERT 3 h + secours, 6 max | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 |

## Horodatages truqués par 100% du SHA-256d : rythme des blocs / rythme prévu (1 = normal)

| Règle | Au plus tôt | Au plus tard | 1 sur 2 au plus tard | 1 sur 7 au plus tard | 1 sur 30 au plus tard | Force le secours |
|---|---|---|---|---|---|---|
| A LWMA (actuel) | 0.02 | 1.00 | 0.99 | 0.15 | 0.03 | 0.02 |
| A LWMA + secours | 0.02 | 1.00 | 1.00 | 53.18 | 27.80 | 0.95 |
| A ASERT 1 h | 0.08 | 1.00 | 1.00 | 0.08 | 0.08 | 0.08 |
| A ASERT 1 h + secours | 0.08 | 1.00 | 1.00 | 0.09 | 0.08 | 1.00 |
| A ASERT 3 h + secours | 0.17 | 1.00 | 1.00 | 0.19 | 0.18 | 1.01 |
| A ASERT 6 h + secours | 0.27 | 1.00 | 1.00 | 0.30 | 0.27 | 1.02 |
| B LWMA | 0.91 | 0.99 | 0.98 | 0.86 | 0.87 | 0.91 |
| B ASERT 3 h + secours | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 |
| B ASERT 3 h + secours, 6 max | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 |

## Opportuniste (10 fois le réseau, seulement quand c'est facile)

| Règle | Rendement par hash (1 = fidèle) | Plus long trou (h) |
|---|---|---|
| A LWMA (actuel) | 1.12 | 0.2 |
| A LWMA + secours | 1.12 | 0.2 |
| A ASERT 1 h | 1.06 | 0.2 |
| A ASERT 1 h + secours | 1.06 | 0.2 |
| A ASERT 3 h + secours | 1.01 | 0.2 |
| A ASERT 6 h + secours | 1.01 | 0.2 |
| B LWMA | 1.12 | 0.2 |
| B ASERT 3 h + secours | 1.05 | 0.2 |
| B ASERT 3 h + secours, 6 max | 0.96 | 0.2 |

## Chaîne privée sur SHA-256d seul : réussite en 6 h (au moins 10 blocs annulés)

| Règle | ×0.5 | ×1.2 | ×2 | ×4 | ×8 | ×200 | ×18000 |
|---|---|---|---|---|---|---|---|
| A LWMA (actuel) | 10% | 100% | 100% | 100% | 100% | 100% | 100% |
| A LWMA + secours | 10% | 100% | 100% | 100% | 100% | 100% | 100% |
| A ASERT 1 h | 10% | 100% | 100% | 100% | 100% | 100% | 100% |
| A ASERT 1 h + secours | 10% | 100% | 100% | 100% | 100% | 100% | 100% |
| A ASERT 3 h + secours | 10% | 100% | 100% | 100% | 100% | 100% | 100% |
| A ASERT 6 h + secours | 12% | 100% | 100% | 100% | 100% | 100% | 100% |
| B LWMA | 0% | 18% | 72% | 100% | 100% | 100% | 100% |
| B ASERT 3 h + secours | 0% | 17% | 72% | 100% | 100% | 100% | 100% |
| B ASERT 3 h + secours, 6 max | 0% | 0% | 0% | 0% | 0% | 0% | 0% |

## Chaîne privée sur les deux algorithmes (SHA, RandomX)

| Règle | ×0, ×200 | ×1.2, ×1.2 | ×4, ×1.2 | ×200, ×0.1 |
|---|---|---|---|---|
| B LWMA | 100% | 100% | 100% | 100% |
| B ASERT 3 h + secours | 100% | 100% | 100% | 100% |
| B ASERT 3 h + secours, 6 max | 0% | 100% | 100% | 32% |

## Plus aucun mineur sur un algorithme pendant 3 jours

| Règle | SHA-256d absent : trou (h) | s par bloc | RandomX absent : trou (h) | s par bloc |
|---|---|---|---|---|
| B LWMA | 0.3 | 121 | 0.3 | 121 |
| B ASERT 3 h + secours | 0.3 | 120 | 0.3 | 120 |
| B ASERT 3 h + secours, 6 max | 71.8 | 43200 | 71.8 | 43200 |

## Part des récompenses, ferme de 200 TH/s installée

| Règle | Ferme | Bitaxe | CPU |
|---|---|---|---|
| A LWMA (actuel) | 99.4% | 0.6% | 0.0% |
| A LWMA + secours | 99.4% | 0.6% | 0.0% |
| A ASERT 1 h | 99.4% | 0.6% | 0.0% |
| A ASERT 1 h + secours | 99.4% | 0.6% | 0.0% |
| A ASERT 3 h + secours | 99.4% | 0.6% | 0.0% |
| A ASERT 6 h + secours | 99.4% | 0.6% | 0.0% |
| B LWMA | 49.8% | 0.3% | 49.9% |
| B ASERT 3 h + secours | 49.8% | 0.3% | 50.0% |
| B ASERT 3 h + secours, 6 max | 49.7% | 0.3% | 50.0% |
| B LWMA, ferme aussi sur RandomX (1 MH/s) | 99.2% | 0.3% | 0.5% |
| B ASERT 3 h + secours, ferme aussi sur RandomX (1 MH/s) | 99.2% | 0.3% | 0.5% |
| B ASERT 3 h + secours, 6 max, ferme aussi sur RandomX (1 MH/s) | 99.2% | 0.3% | 0.5% |

## Ferme (moitié du réseau) coupée en plusieurs identités

| Identités | Part des blocs |
|---|---|
| 1 | 49.9% |
| 10 | 49.9% |
| 100 | 49.9% |

## Minage égoïste : revenu selon la part des blocs trouvés

| Part des blocs | Revenu, mal connecté | Revenu, bien connecté |
|---|---|---|
| 20% | 13.1% | 18.4% |
| 30% | 27.5% | 32.9% |
| 40% | 49.0% | 53.1% |
| 50% | 99.3% | 99.4% |
