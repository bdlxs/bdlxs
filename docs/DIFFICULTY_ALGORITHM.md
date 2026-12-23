# Difficulté : ASERT avec secours (à l'essai)

État : **programmé en regtest seulement**. Sur le réseau principal, la règle reste LWMA-1 et le
nœud refuse l'option. Pourquoi ce choix : [ASIC_RESISTANCE.md](ASIC_RESISTANCE.md), section 4.

Essayer : `monnaie --node --regtest --asert-height 50`. Tous les nœuds de test doivent donner la
même hauteur, et un dossier de données garde la sienne : en changer demande un dossier neuf.

## Règle

Soit `A` la hauteur d'activation. Les blocs avant `A` suivent LWMA-1. Pour un bloc de hauteur
`h >= A` daté `t`, dont le parent est daté `tp` :

1. **Ancre** : le bloc `A - 1`, son heure `ta`, et la cible `Ta` que LWMA-1 donne au bloc `A`.
2. **Retard** : `r = tp - ta - 60 × (h - A)` secondes (négatif si la chaîne est en avance).
3. **ASERT** : `cible = Ta × 2^(r / 3600)`, calculée en entiers comme aserti3-2d de Bitcoin Cash
   (exposant sur 16 bits après la virgule, arrondi vers le bas, polynôme du 3e degré), bornée entre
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

## Vérifications

- `tests/data/asert_vectors.json` : 400 cas produits par le calcul Python, recalculés par le nœud.
- `MONNAIE_ASERT=50 python3 tests/e2e_regtest.py` et `e2e_p2p.py` : essais sur de vrais nœuds, avec
  activation au bloc 50.

Reste à faire avant toute activation : relecture indépendante, essai avec un Bitaxe, réseau de
test privé, puis accord du propriétaire sur la hauteur.
