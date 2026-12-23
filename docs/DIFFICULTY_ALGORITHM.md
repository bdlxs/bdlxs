# Difficulté : ASERT avec secours (à l'essai)

État : **programmé en regtest seulement**. Sur le réseau principal, la règle reste LWMA-1 et le
nœud refuse l'option. Pourquoi ce choix : [ASIC_RESISTANCE.md](ASIC_RESISTANCE.md), section 4.

Essayer : `monnaie --node --regtest --asert-height 50`. Tous les nœuds de test doivent donner la
même hauteur. Au démarrage, un nœud refuse des données construites avec une autre règle : il faut alors
un dossier neuf (en gardant `wallet.json`).

## Règle

Soit `A` la hauteur d'activation. Les blocs avant `A` suivent LWMA-1. Pour un bloc de hauteur
`h >= A` daté `t`, dont le parent est daté `tp` :

1. **Ancre** : le bloc `A - 1`, son heure `ta`, et la cible `Ta` que LWMA-1 donne au bloc `A`.
2. **Retard** : `r = tp - ta - 60 × (h - A)` secondes (négatif si la chaîne est en avance).
3. **ASERT** : `cible = Ta × 2^(r / 3600)`, calculée en entiers comme aserti3-2d de Bitcoin Cash
   (exposant sur 16 bits après la virgule, arrondi vers zéro, polynôme du 3e degré), bornée entre
   1 et la limite du réseau, puis arrondie au format compact.
4. **Secours** : `e = t - tp`. Si `e > 1200`, la cible compacte est multipliée par
   `2^(1 + (e - 1200) div 600)`, bornée à la limite, puis arrondie au format compact.

L'en-tête doit porter exactement cette valeur. Les règles d'horodatage ne changent pas : plus
tard que la médiane des 11 précédents, au plus 600 s dans le futur.

## Conséquences pour le minage

Avec le secours, la difficulté dépend de l'heure du bloc. Un travail vaut donc pour une plage
d'heures (`mintime` et `maxtime` dans `getblocktemplate`). Le serveur Stratum envoie un nouveau
travail à chaque palier (contrôle toutes les 2 s) et refuse une part datée hors de la plage. Rien
ne change pour les mineurs : en-tête de 80 octets, Stratum V1, version rolling.

## Faiblesse connue : remplacer un bloc de secours

Relecture indépendante du 23/12/2026. Un bloc trouvé grâce au secours a peu de travail. Le remplacer
par un voisin daté d'un palier plus tôt coûte moins cher que miner à sa suite, et le voisin gagne car
il a plus de travail. Un tricheur peut aussi dater son bloc 600 s dans le futur pour avancer d'un
palier. Pendant le retour à la normale après le départ d'une grosse ferme (simulation simplifiée du
relecteur, 40 tirages) :

| Part de puissance du tricheur | Part des blocs, honnête | Part des blocs, en trichant |
|---:|---:|---:|
| 9 % | 8 % | 16 % |
| 20 % | 18 % | 31 % |
| 33 % | 30 % | 45 % |

Hors de cette période, le gain est faible (33 % : 30 % puis 32 % des blocs ; 50 % : 53 %). En
attendant mieux : ne pas se fier à un paiement récent pendant une remise en route. **Des variantes du
secours sont à comparer avant toute activation** ; en choisir une change la règle et demande
l'accord du propriétaire.

## Vérifications

- `tests/data/bch_asert_vectors.txt` : 1 320 exemples officiels de Bitcoin Cash, tous retrouvés.

- `tests/data/asert_vectors.json` : 400 cas produits par le calcul Python, recalculés par le nœud.
- `MONNAIE_ASERT=50 python3 tests/e2e_regtest.py` et `e2e_p2p.py` : essais sur de vrais nœuds, avec
  activation au bloc 50.

Reste à faire avant toute activation : variantes du secours, retour automatique sur la bonne chaîne
d'un nœud mis à jour trop tard, essai avec un Bitaxe, réseau de test privé, puis accord du propriétaire sur la hauteur.
