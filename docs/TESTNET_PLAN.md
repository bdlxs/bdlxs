# Plan des réseaux de test

But : essayer ASERT, le secours et la protection de 2 h avec de vraies machines et du vrai temps, avant
de décider pour le réseau principal (décision finalement prise avant la fin des essais, voir
[ACTIVATION.md](ACTIVATION.md)). **État au 24/12/2026 : `--testnet` est programmé et installé sur nos
deux machines (étape 1).**

## Pourquoi pas le regtest

Le regtest sert aux essais automatiques : sa difficulté est presque nulle, chacun y crée des blocs à la
demande, et la règle dépend d'une option au lancement. Un réseau de test doit avoir ses propres
paramètres, fixes et identiques pour tous.

## Paramètres

Un troisième réseau, `--testnet`, à part des deux autres :

| Paramètre | Valeur |
|---|---|
| Ports | 59735 (nœuds), 59736 (commandes), 59737 (minage) |
| Adresses | `tbxl1…` |
| Identifiant de réseau et genesis | neufs |
| Difficulté | LWMA jusqu'au bloc 299, ASERT et secours à partir du bloc 300 |
| Protection de 2 h | active dès le départ |
| Pièces | sans valeur ; le réseau peut être remis à zéro |

Commencer en LWMA permet d'essayer aussi le passage d'une règle à l'autre, sur le modèle de ce qui
serait fait sur le réseau principal.

## Étape 1 : réseau privé (nos machines)

Durée : 2 jours pour les incidents, puis le réseau tourne en fond jusqu'à 7 jours pour repérer les défauts lents. Deux nœuds par machine, car un nœud isolé ne rend aucun bloc définitif. Un
petit mineur sur processeur par machine (`examples/cpuminer.rs`, 2 et 0,5 MH/s) : le Bitaxe reste sur le
réseau principal. Les nœuds ne sont joignables que depuis la maison.

`tests/testnet/essais.py` relève l'état chaque minute et déroule les incidents :

| Heure | Essai | Réussi si |
|---|---|---|
| vers 5 h | Passage au bloc 300 | aucun nœud ne se sépare |
| entre les essais | Marche normale | 55 à 65 s par bloc en moyenne |
| 10 h | Mineurs arrêtés 3 h | la chaîne repart seule |
| 16 h | Machines séparées 1 h | elles se rejoignent seules |
| 22 h | Machines séparées 3 h | chacune garde sa chaîne ; le choix à la main les réunit |
| 30 h | Nœuds tués sans prévenir | ils reprennent sans aide |
| 36 h | Quatre fois plus de puissance pendant 1 h, puis départ | blocs réguliers en quelques heures |

Résultat à tout moment : `python3 ~/Jeux/bdlxs-test/essais.py bilan`.

**Pas couvert, à faire à la main** : prise de courant débranchée, horloge décalée de 5 min, bloc caché 3 h,
nœud resté à une ancienne version. Et 2,5 MH/s de processeur ne remplacent pas un vrai mineur : un
essai avec un Bitaxe reste à faire.

## Étape 2 : attaques volontaires

Sur ce réseau privé seulement, avec de la puissance à nous : ferme simulée, heures truquées, minage
égoïste, faux voisins, messages absurdes. Chaque défaut trouvé reçoit un essai automatique, et l'étape
1 recommence.

## Étape 3 : relecture humaine

Une personne qui connaît Bitcoin relit la règle, le code et les résultats.

## Étape 4 : réseau public de test

Au moins 30 jours et 5 nœuds, dont 3 tenus par d'autres personnes. Appareils à essayer : NerdQaxe,
NerdMiner et BDLMiner en plus du Bitaxe.

## Avant le réseau principal

Toutes les étapes réussies, tous les nœuds connus à jour, une hauteur annoncée au moins deux semaines
à l'avance, et l'accord écrit du propriétaire. Sinon, on attend.
