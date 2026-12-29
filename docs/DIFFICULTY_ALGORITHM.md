# Difficulté : ASERT avec secours

> **Version 1.3.0 : le rythme lent du bloc 23 000 est annulé.** Ce qui le décrit ci-dessous ne s'applique pas au réseau principal.

> **24/12/2026 : activé sur le réseau principal au bloc 2100**, par décision du propriétaire. La protection de
> 2 h y est active depuis ce jour. La suite décrit l'étude, faite avant cette décision.

> **Blocs RandomX** : règles et difficulté dans [CONSENSUS_SPEC.md](CONSENSUS_SPEC.md), dès le bloc 10 100.

État pendant l'étude : **programmé en regtest seulement**. Sur le réseau principal, la règle reste LWMA-1 et le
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
4. **Hausse limitée** : la cible est au moins `Tp div 6 × 5`, où `Tp` est la cible du parent, secours
   compris. La difficulté monte donc d'au plus 20 % d'un bloc au suivant. Bornée à la limite,
   puis arrondie au format compact.
5. **Secours** : `e = t - tp`. Si `e > 1200`, cette cible est multipliée par
   `2^(1 + (e - 1200) div 600)`, bornée à la limite, puis arrondie au format compact.
6. **Dates** : `t > tp`, en plus de la médiane des 11 précédents, et `t` au plus 120 s après
   l'horloge du nœud (600 s avant l'activation).

L'en-tête doit porter exactement la cible obtenue. L'horloge de chaque nœud et de chaque serveur de
minage doit être juste à moins de 2 min.

## Limite SHA-256d sur le réseau principal

| Hauteur du bloc candidat | Cible SHA-256d la plus facile | Difficulté approximative |
|---|---|---:|
| Jusqu'à 9 999 | `1d00ffff` | 1 |
| 10 000 à 10 299 | `1a01ad7d` | 10 000 000 |
| Dès 10 300 | `1b00a7c5` | 100 000 |

Cette limite borne ASERT, la hausse limitée et le secours. Le bloc 10 300 suit le même calcul que le
précédent, à partir des deux derniers blocs SHA-256d. La cible peut s'assouplir si le calcul ou le secours
le demande. La [simulation du minimum](../research/sim/minimum.md) compare les délais.

**Tous les nœuds doivent passer en 1.5.3 avant le bloc 10 300.** Cette règle plus souple sépare la chaîne
dès qu'un ancien nœud refuse un bloc devenu valide. Si les mineurs se raréfient, le minimum abaissé réduit
le travail nécessaire pour attaquer la chaîne.

## Rythme lent : un bloc toutes les 7 heures

**Programmé au bloc `S` = 23 000 du réseau principal**, vers le 7 janvier 2027. En regtest : `--slow-height S`, plus haut
que `--asert-height`. Rien sur le réseau de test.

À partir du bloc `S` : 25 200 s par bloc, demi-vie de 2 jours (comme Bitcoin Cash), secours après 2 jours sans bloc
puis chaque jour. L'horaire repart du bloc `S - 1`, avec la cible qu'ASERT donnait au bloc `S`, divisée par 420. Pour
le bloc `S` seulement, la hausse limitée compare à la cible du parent divisée par 420 : le changement se fait donc en
un bloc. Les dates (point 6) ne changent pas.

**Attente d'une récompense** : 10 blocs au lieu de 100, soit environ 3 jours (100 blocs en prendraient 29). C'est plus
que les 6 blocs qui rendent un bloc définitif. La règle dépend du bloc où la récompense est dépensée.

La difficulté passe d'environ 25 000 à 10 millions avec 1,8 TH/s, puis suit les mineurs : ce n'est pas un minimum. Dix
fois plus de mineurs la portent à 100 millions, dix fois moins à 1 million. Des durées toutes multipliées par 420
suivraient trop lentement ; une demi-vie d'un jour ferait trop varier la difficulté
([slow.md](../research/sim/slow.md)).

**Monnaie** : un bloc crée exactement ce que les 420 blocs d'une minute qu'il remplace auraient créé, soit 21 000 BXL
au départ. La quantité par jour (72 000 BXL), les dates des moitiés (tous les 4 ans environ) et le total (un peu moins
de 210 240 000 BXL) ne changent pas. Le bloc à cheval sur une moitié paie chaque part à son prix.

**Blocs définitifs** : 2 h ne suffisent plus, il faut aussi 6 blocs au-dessus, soit environ 42 h. Sans cette deuxième
condition, deux nœuds avec un dernier bloc différent figeraient chacun le leur et resteraient séparés.

Un nœud pas mis à jour bannit les nœuds à jour (`bad-diffbits`) et reste à part.

`python3 research/sim/slow.py` et `python3 tests/e2e_slow.py`.

## Conséquences pour le minage

Avec le secours, la difficulté dépend de l'heure du bloc. Un travail vaut donc pour une plage
d'heures (`mintime` et `maxtime` dans `getblocktemplate`). Le serveur Stratum envoie un nouveau
travail à chaque palier (contrôle toutes les 2 s) et refuse une part datée hors de la plage. Rien
ne change pour les mineurs : en-tête de 80 octets, Stratum V1, version rolling.

## Pourquoi limiter la hausse et serrer les dates

La première version (ASERT et secours seuls) avait une faiblesse, trouvée par une relecture
indépendante le 23/12/2026. Un bloc trouvé grâce au secours a peu de travail. Le remplacer par un
voisin daté d'un palier plus tôt coûtait moins cher que miner à sa suite, et le voisin gagnait car il
avait plus de travail. `research/sim/rescue.py` compare dix variantes avec des blocs concurrents
([rescue.md](../research/sim/rescue.md)). Part des blocs d'un tricheur pendant les 12 h après le
départ d'une ferme de 20 PH/s (120 tirages) :

| Part de puissance du tricheur | Première version | Règle retenue |
|---:|---:|---:|
| 10 % | 14,6 % | 10,3 % |
| 20 % | 26,8 % | 21,0 % |
| 45 % | 52,3 % | 46,8 % |

Avec la règle retenue, plus aucun bloc n'est remplacé, et la reprise est plus rapide : 63 blocs en
12 h au lieu de 37. Les points 4 et 6 vont ensemble : sans dates croissantes, limiter la hausse
laisse un mineur seul créer plus de 100 fois trop de blocs.

## Le bloc caché

**Cette règle ne doit pas être activée sur le réseau principal sans la protection ci-dessous.**
Deuxième relecture indépendante du 23/12/2026, reproduit sur un vrai nœud de test.

Une ferme fait monter la difficulté pendant une heure, mine un bloc de plus, le garde secret et s'en
va. Le réseau repart grâce au secours, avec des blocs très faciles. Ce seul bloc secret contient plus
de travail que tous ceux-là : publié plus tard, il les efface.

| Publié après | Blocs honnêtes effacés (ferme de 20 PH/s, 6 tirages) |
|---:|---:|
| 12 h | 58 à 68 |
| 48 h | environ 2 100 |
| 120 h | environ 6 400 |

Le bloc secret coûte environ 28 s de travail à la ferme, et le danger dure environ 6 jours. Une ferme
900 fois plus forte que le réseau ou moins n'efface rien après 12 h. Le défaut vient du secours
lui-même, pas de la hausse limitée.

### Protection programmée

`src/finality.rs`. Elle ne change pas la validité des blocs, seulement le choix entre deux chaînes :

> Un bloc que le nœud a depuis plus de 2 h devient définitif. Le nœud refuse toute chaîne qui ne le
> contient pas, quel que soit son travail. Seul compte le temps passé bien relié : un nœud isolé ne fige
> rien, et rejoint les autres à son retour.

- **Bien relié** : un pair donné par `--peer` (et appelé par ce nœud) ou de la maison, sinon deux pairs que le nœud a lui-même
  appelés, dans des réseaux différents. Les inconnus qui se connectent ne comptent pas, ni les pairs qui
  suivent une autre chaîne. Une chaîne plus lourde annoncée sans ses blocs n'arrête pas le compteur : la
  retenir suffirait sinon à suspendre la protection.
- **Nœud neuf devant deux chaînes** d'au moins 10 blocs : il avertit, ne fige rien, et `monnaie chain list`
  affiche `"conflict": true`. L'utilisateur compare avec un nœud de confiance, puis lance `chain choose`.
- **Bloc de confiance** : `--trusted-block HAUTEUR:HASH` au premier démarrage. Le nœud n'accepte que la chaîne
  qui le contient. Chacun choisit le sien ; aucun n'est écrit dans le programme.

- Le fichier `final` du dossier de données garde le bloc définitif, le choix manuel en attente et
  l'heure d'arrivée des blocs récents. Après un redémarrage, l'attente reprend où elle en était, à
  une minute près ; le temps éteint ne compte pas.
- `--max-split SECONDES` change le délai, pour les essais. Refusé sur le réseau principal.
- `monnaie chain list` montre les chaînes connues. `monnaie chain choose HASH` choisit la chaîne qui
  contient ce bloc, même si elle a moins de travail. Le nœud garde sa chaîne, et mine dessus, jusqu'à avoir tous les
  blocs de l'autre. Chaîne invalide : rien ne change. Bloc de sa propre chaîne : annule seulement un
  choix en attente.
- Un choix à la main est écrit sur le disque avant le changement de chaîne ; s'il ne peut pas l'être,
  il est abandonné. Après un arrêt brutal, le nœud le reprend.
- Bloc définitif absent de la chaîne du nœud (changement coupé, données de la chaîne effacées ou
  restaurées d'une copie plus ancienne) : le nœud refait sa chaîne, mais ne mine pas et ne dépasse
  pas la hauteur du bloc définitif avant de l'avoir retrouvé. Le journal le rappelle toutes les
  10 minutes, et `monnaie chain list` affiche `"waiting_for_final": true`.
- **S'il ne revient jamais** (plus aucun nœud n'a cette chaîne) : `monnaie chain list`, puis `monnaie
  chain choose` avec le hash de la chaîne à garder, même si c'est déjà celle du nœud. Pour repartir de
  zéro exprès, effacer aussi `final` avec les données de la chaîne, nœud arrêté.
- **Deux nœuds séparés plus de 2 h, chacun avec des blocs que l'autre n'a pas** : chacun garde sa
  chaîne. Celui qui refuse une chaîne plus lourde l'écrit dans son journal ; l'autre ne voit qu'une
  chaîne plus légère et ne dit rien. Lancer `monnaie chain list` sur les deux, puis `chain choose` sur
  celui qui doit changer (en général celui dont la chaîne a le moins de travail).
- La protection doit être sur tous les nœuds du réseau : un nœud sans elle suit la chaîne la plus
  lourde, même tardive, et se sépare de ceux qui la refusent.
- Le journal avertit quand une chaîne plus lourde est refusée, et quand 10 blocs ou plus sont
  remplacés.
- `python3 tests/e2e_split.py` (attaque, redémarrage, nœud isolé) et `python3 tests/e2e_choose.py`
  (passage à la main sur une chaîne plus légère), sur de vrais nœuds ; `python3 tests/e2e_restore.py`
  (données effacées, arrêts brutaux pendant un choix).

Troisième relecture indépendante du 23/12/2026 : 7 défauts importants, surtout du choix manuel,
corrigés avec un test pour chacun.

Quatrième relecture du même jour : pas de contournement trouvé par un pair. Trois défauts corrigés avec
leurs tests : arrêt du nœud sur un champ mal formé (aussi sur le réseau principal), nœud bloqué quand
ses données sont plus anciennes que `final`, choix à la main écrit trop tard.

`research/sim/hidden.py` avait comparé huit protections ([hidden.md](../research/sim/hidden.md)) :

- Se fier à la **date** écrite dans la branche ne suffit pas : une ferme qui date ses blocs de
  maintenant efface encore 6 h de chaîne.
- Le bloc caché n'efface plus que 2 à 4 blocs en moyenne au pire moment simulé, et une ferme qui
  revient 2 h au plus, environ 115 blocs. Sans protection, elle refait 48 h (2 900 blocs) en 10 s
  de travail. **C'est déjà vrai avec la règle LWMA du réseau principal.**

Prix à payer :

- deux groupes de nœuds coupés l'un de l'autre plus de 2 h restent séparés : il faut choisir une
  chaîne à la main sur chaque nœud ;
- deux nœuds d'une même maison restent connectés entre eux pendant une panne d'Internet : ils ne se
  croient pas isolés, et figent leur chaîne après 2 h ;
- un attaquant peut viser la limite des 2 h pour séparer les nœuds ;
- un nœud neuf n'a rien vu en direct : sans bloc de confiance, il suivrait la chaîne au bloc secret pendant
  6 jours environ. Il avertit s'il connaît aussi l'autre chaîne, mais ne le peut pas si tous ses pairs la cachent ;
- un nœud relié seulement à un inconnu ne fige rien : il n'est pas protégé contre un bloc caché ;
- dix blocs faciles à fabriquer suffisent à mettre un nœud neuf dans le doute : il n'est pas protégé tant que
  son utilisateur n'a pas choisi. Exiger plus de travail cacherait la bonne chaîne dans le cas du bloc secret ;
- une box qui remplace l'adresse des visiteurs par la sienne les ferait passer pour des pairs de la maison ;
- un nœud qui télécharge pendant plus de 2 h une meilleure chaîne fige la sienne : il faut alors
  choisir à la main (le journal le signale) ;
- après un choix manuel, les blocs quittés restent sur le disque jusqu'au changement de chaîne ou au
  redémarrage suivant : ensuite, revenir en arrière demande un pair qui les a encore ;
- la commande de choix demande un mot de passe, tiré au hasard à chaque démarrage et gardé dans le
  fichier `rpc.password` du dossier de données. Il arrête les autres utilisateurs de la machine et
  les pages web, pas un programme lancé par l'utilisateur du nœud, qui peut lire ce fichier.

Attendre plus de 2 h avant de considérer un paiement comme sûr.

## Autres limites connues

- une ferme de passage prend environ 850 blocs en une heure ;
- le calcul ignore les délais du réseau ;
- minage égoïste pendant la reprise : 40 % de la puissance donne 53 % des blocs, 33 % ne rapporte
  rien (stratégie simple du relecteur, 3 000 tirages) ;
- remplacer un bloc de secours isolé coûte plus que miner à sa suite, sauf tout près de la difficulté
  minimale. Remplacer plusieurs blocs d'un coup peut coûter moins : cela sert à un mineur
  majoritaire, pas à une minorité de 20 à 45 % dans les essais ;
- si le bloc `A - 1` est daté dans le futur, le serveur ne donne pas de nouveau travail pendant
  8 min au plus ;
- en regtest, `generate` s'arrête après environ 120 blocs d'un coup : chaque bloc avance d'une
  seconde, et les dates finissent par dépasser l'horloge de 2 min.

## Vérifications

- `tests/data/bch_asert_vectors.txt` : 1 320 exemples officiels de Bitcoin Cash, tous retrouvés.

- `tests/data/asert_vectors.json` : 400 cas produits par le calcul Python, recalculés par le nœud.
- `MONNAIE_ASERT=50 python3 tests/e2e_regtest.py` et `e2e_p2p.py` : essais sur de vrais nœuds, avec
  activation au bloc 50.

Reste à faire avant toute activation : relecture de la protection contre le bloc caché, retour automatique sur la bonne chaîne
d'un nœud mis à jour trop tard, essai avec un Bitaxe, réseau de test privé, puis accord du propriétaire sur la hauteur.
