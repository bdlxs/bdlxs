# Mesures

Relevées le 23/12/2026 sur le vrai réseau et ses machines. Une seule mesure à chaque fois : ce sont
des ordres de grandeur.

## La chaîne

| Mesure | Valeur |
|---|---|
| Blocs | 1 485 |
| Temps moyen entre deux blocs (depuis le bloc 200, sans les trois arrêts du minage de plus de 30 min) | 60,7 s, pour 60 s visées |
| 99 % des blocs arrivent en moins de | 5 min 10 s |
| Difficulté des 300 derniers blocs | 12 839 à 24 956, 17 789 en moyenne |
| Puissance estimée d'après ces blocs | 1,36 TH/s |

## Le nœud

| Mesure | Machine | Valeur |
|---|---|---|
| Synchronisation complète, 1 485 blocs presque vides | PC, depuis le mini PC sur le réseau local | 9,4 s |
| Mémoire, nœud installé (`8912af6`) avec serveur de minage | mini PC (Pentium G3250T, 2 cœurs) | 20 Mo |
| Processeur | mini PC | 36 s de calcul en 7 h 24 |
| Dossier de données | mini PC | 2,1 Mo |

Un petit PC ancien suffit donc largement aujourd'hui. **Pas mesuré : des blocs pleins** (jusqu'à
4 Mo chacun). Ils changeraient tout : environ 5,8 Go par jour au maximum théorique.

## Le mineur (Bitaxe Gamma, BM1370)

| Mesure | Valeur |
|---|---|
| Puissance annoncée par l'appareil | 1,23 TH/s |
| Consommation annoncée | 25 W |
| Température | 60,5 °C |
| Parts en 1 h 07 | 239 acceptées, 1 refusée |

## Le portefeuille

| Mesure | Valeur |
|---|---|
| Vérifier un mot de passe | environ 0,5 s sur le PC, 1 s sur le mini PC |
| Plus grand envoi | environ 1 470 pièces |

## Le simulateur

Résultats des règles de difficulté : [results.md](../research/sim/results.md),
[rescue.md](../research/sim/rescue.md) et [hidden.md](../research/sim/hidden.md).
