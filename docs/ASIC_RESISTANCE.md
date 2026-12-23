# Minage domestique et résistance à la centralisation : audit et choix

État : **phases A, B et C (audit, étude comparative, simulateur)**. Aucune règle de consensus n'est modifiée.
BDLXS n'est pas « ASIC-resistant » et ce document ne prétend pas qu'elle puisse le devenir.

## 1. État actuel

| Sujet | Aujourd'hui | Fichier |
|---|---|---|
| Preuve de travail | SHA-256d sur l'en-tête Bitcoin de 80 octets | `src/header.rs` |
| Difficulté | LWMA-1, 60 blocs, intervalles plafonnés à 6 × 60 s | `src/consensus.rs` |
| Horodatage | > médiane des 11 derniers, ≤ heure locale + 600 s | `src/consensus.rs` |
| Choix de chaîne | plus grand travail cumulé, `2^256 / (cible + 1)` par bloc | `src/headertree.rs` |
| Version | 3 bits de tête `001`, bits 13 à 28 libres (version rolling) | `src/params.rs` |
| Minage | Stratum V1 solo, extranonce, BIP310, difficulté variable | `src/pool.rs` |

Mesuré le 2026-12-23 sur les 1 066 premiers en-têtes : 65 s par bloc en moyenne après le bloc 200
(le minage a été coupé quelques fois), environ 1,1 TH/s, soit un seul Bitaxe. Les bits 0 à 12 de la
version sont à zéro dans tous les blocs : ils pourraient porter un numéro d'algorithme, comme chez
DigiByte et Myriadcoin (bits 8 à 11), sans gêner un Bitaxe, qui ne touche qu'aux bits 13 à 28.

Tests existants : 247 unitaires, 3 jeux de vecteurs, 2 essais de bout en bout, tous réussis.

## 2. Risques constatés

### 2.1 Passage éclair d'une grosse ferme (le plus grave)

La difficulté monte en moins d'une heure, puis la ferme part et la laisse très haute. Avec 20 PH/s
pendant une heure (environ 27 $ de location), la règle actuelle laisse la chaîne **plus de deux
semaines sans bloc**, et il lui faut près de quatre mois pour retrouver son rythme. Le détail et les
remèdes sont en section 4.

### 2.2 Attaque à 51 %

Au prix moyen du minage Bitcoin (environ 32 $ par PH/s et par jour en août 2026, hors minimum de
commande et marge du loueur) :

| Réseau honnête | Louer autant de puissance |
|---|---:|
| 1,1 TH/s (aujourd'hui) | 0,04 $ par jour |
| 100 Bitaxe | 4 $ par jour |
| 1 000 Bitaxe | 38 $ par jour |

Aucun réglage ne rend une petite chaîne sûre contre cela. Tant que BXL n'a pas de valeur, le
gain d'un attaquant est nul ; un échange contre de l'argent changerait tout.

### 2.3 Mineurs ESP32

Un ESP32 à 1 MH/s (chiffre haut, annoncé par NMMiner) trouverait seul un bloc tous les 2 ans sur le
réseau actuel, et tous les 228 ans face à 100 Bitaxe. Avec le plancher actuel de difficulté (256),
il n'envoie qu'une part tous les 13 jours. Une pool lui verserait sa juste part, environ
0,07 BXL par jour aujourd'hui. Aucune règle honnête ne peut faire beaucoup mieux.

### 2.4 Serveur Stratum

Les parts en double ne sont pas refusées. Sans effet en solo (seul un bloc paie), mais
indispensable à corriger avant toute pool avec partage. Pas de limite de connexions non plus.

## 3. Architectures comparées

| | A. SHA-256d amélioré | B. SHA-256d + RandomX | C. SHA-256d + RandomX + ESP-PoW |
|---|---|---|---|
| Bitaxe, NerdQaxe, BDLMiner | inchangés | inchangés | inchangés |
| Part des blocs qu'un ASIC SHA peut prendre | 100 % | ~50 % | ~40 % |
| Chaîne vivante si une ferme SHA part | non, sauf meilleure difficulté | oui, au ralenti | oui, au ralenti |
| ASIC RandomX | sans objet | existe (Antminer X9) | existe |
| Coût pour chaque nœud | nul | 256 Mio de RAM, vérification bien plus lente que SHA-256d | idem, plus un algorithme non éprouvé |
| Nouvelle dépendance | aucune | bibliothèque RandomX (C++) | idem + code maison |
| Complexité et surface d'attaque | faible | forte | très forte |

### Ce que le Multi-PoW apporte, et ce qu'il n'apporte pas

- **Il plafonne la part des récompenses** d'un type de matériel. C'est son vrai bénéfice.
- **Il garde la chaîne en vie** quand un algorithme s'arrête.
- **Il n'empêche pas une attaque à 51 %.** Avec la moyenne géométrique des travaux (DigiByte,
  Myriadcoin) et deux algorithmes à 50 %, il suffit d'environ 2 fois la puissance SHA honnête, au
  lieu de 1, pour annuler 10 blocs en moins de 6 h dans 72 % des cas simulés, et de 4 fois pour
  réussir toujours. Une ferme de 20 PH/s en a 18 000 fois plus que nous.
- **Exiger des blocs de tous les algorithmes** ferme cette porte mais bloque la chaîne si un
  algorithme n'a plus de mineur.
- Verge (2018) : horodatages manipulés et un seul algorithme ont suffi à prendre la chaîne malgré
  cinq algorithmes. Myriadcoin a dû changer ses règles de travail et de time-warp par étapes, et a
  fini par accepter le minage fusionné sur SHA-256d et Scrypt.

### RandomX n'est plus réservé aux CPU

Le Bitmain Antminer X9 est annoncé à 1 MH/s pour 2 472 W et environ 5 600 $. Un gros CPU
domestique fait de l'ordre de 10 à 20 kH/s : une machine en vaut 50 à 100. RandomX répartit donc
mieux que SHA-256d, sans exclure l'industrie. (Chiffres du fabricant et de revendeurs.)

### ESP-PoW

Un ESP32 a environ 520 Kio de mémoire. Tout calcul qui y tient, tient aussi dans le cache d'un
CPU, bien plus rapide. Un algorithme « pour ESP32 » serait donc, selon toute vraisemblance, miné par des CPU et des
GPU, et 20 % des blocs iraient au premier serveur venu. À garder comme sujet de recherche, jamais
sur la chaîne principale sans preuve du contraire. La pool est la bonne réponse pour ces appareils.

## 4. Simulateur

`research/sim/` : `python3 research/sim/run.py` refait tous les tableaux de
[results.md](../research/sim/results.md) en moins d'une minute. `test_sim.py` vérifie que sa copie de
la règle actuelle retrouve exactement la difficulté des blocs 61 à 999 de la vraie chaîne.

« Secours » : si aucun bloc du même algorithme n'est venu depuis 20 min, la cible double, puis
double encore toutes les 10 min.

| Règle (option A) | Trou après 20 PH/s | Retour au rythme | Blocs pris par la ferme en 1 h | Horodatages truqués |
|---|---:|---:|---:|---|
| LWMA (actuel) | 420 h | 2 723 h | 205 | jamais trop de blocs |
| LWMA + secours | 1,8 h | 13 h | 205 | **53 fois trop de blocs** |
| ASERT 1 h | 120 h | 120 h | 854 | jamais trop de blocs |
| **ASERT 1 h + secours** | **1,7 h** | **14 h** | 854 | jamais trop de blocs |
| ASERT 3 h + secours | 1,6 h | 36 h | 2 203 | 1 % de trop au plus |

- **LWMA + secours est à proscrire.** Un mineur seul maître du SHA-256d date un bloc sur sept au plus
  tard et les autres au plus tôt : le secours se déclenche en boucle et la difficulté s'effondre.
  C'est le type de faille qui a touché Verge.
- **ASERT résiste** car il suit un horaire absolu : ce qui est pris en avance est rendu ensuite.
- Le secours seul avait une faiblesse, absente de ce simulateur. Elle est corrigée en limitant la
  hausse et les dates : voir [DIFFICULTY_ALGORITHM.md](DIFFICULTY_ALGORITHM.md).
- Prix à payer : une ferme de passage prend 854 blocs au lieu de 205 avec la règle actuelle.
- Aucune règle de l'option A ne change la réussite d'une chaîne privée : à 1,2 fois la puissance
  honnête, elle réussit toujours en 6 h.

Option B (SHA-256d + RandomX) :

- La chaîne ne se fige pas : 20 min de trou au plus dans tous les départs, même si un algorithme
  disparaît.
- Une ferme SHA-256d installée prend 50 % des récompenses au lieu de 99 %. Mais une ferme qui ajoute
  un seul Antminer X9 reprend 99 % du tout (réseau d'un Bitaxe et d'un CPU).
- Limiter à 6 blocs de suite par algorithme bloque l'attaque par SHA-256d seul, mais **arrête la
  chaîne** dès qu'un algorithme n'a plus de mineur. Et 1,2 fois la puissance honnête sur les deux
  suffit alors à gagner : à notre taille, un Bitaxe et un PC.
- Un mineur majoritaire sur SHA-256d y trouve la moitié des blocs, assez pour un minage égoïste.

Couper une ferme en 100 identités ne change rien à sa part : les limites par connexion ou par
adresse ne protègent pas le consensus.

## 5. Recommandation et suite

**Option A, avec ASERT (demi-vie 1 h) et secours. Option B gardée en réserve, option C écartée.**

B ne remplit pas les critères fixés : elle n'est pas plus sûre contre un attaquant qui a les deux
matériels, et coûte une dépendance C++, de la mémoire et beaucoup de code sensible. À revoir si de
vrais mineurs CPU rejoignent le réseau.

Tout changement de difficulté est un hard fork : activation à une hauteur annoncée, blocs passés
validés avec les règles actuelles, genesis intact. C'est avant l'arrivée d'autres nœuds que cela
coûte le moins.

| Phase | Contenu | Consensus modifié ? |
|---|---|---|
| A, B, C | ce document et le simulateur | non |
| — | **validation du propriétaire** | — |
| D | `CONSENSUS_SPEC.md`, `DIFFICULTY_ALGORITHM.md`, `THREAT_MODEL.md` | non |
| E | ASERT + secours en regtest, vecteurs communs Rust et Python | regtest |
| F | pool domestique, essais Bitaxe et ESP32 | non |
| G à I | testnet privé, essais adverses, relecture indépendante | testnet |
| J, K | testnet public, puis activation à une hauteur annoncée | principal, sur accord |

Fichiers concernés par A : `consensus.rs`, `params.rs`, et `mining.rs` et `pool.rs`, car avec le
secours la difficulté dépend de l'heure du bloc : le serveur doit envoyer un nouveau travail à
chaque palier et refuser les parts datées d'un autre.

## 6. Limites de cette étude

Simulation simplifiée : pas de délai de réseau, donc aucun bloc orphelin ; 60 tirages par attaque
(± 6 points environ) ; quelques stratégies de triche seulement, pas toutes. L'essai a porté sur un
réseau minuscule. Prix et
puissances issus d'annonces et de sites spécialisés, non mesurés. Aucun essai matériel n'a été fait
pour ce document.

## Sources

- [Myriadcoin, historique des hard forks (MIP 0)](https://github.com/myriadcoin/myriadcoin/blob/master/doc/mip0.md)
  et [`chain.cpp`](https://github.com/myriadteam/myriadcoin/blob/master/src/chain.cpp)
- [DigiByte, `chain.cpp`](https://github.com/DigiByte-Core/digibyte/blob/develop/src/chain.cpp)
  et [`block.h`](https://github.com/DigiByte-Core/digibyte/blob/develop/src/primitives/block.h)
- [RandomX](https://github.com/tevador/RandomX)
- [Antminer X9 (Bitmain)](https://www.bitmain.com.de/?p=3987),
  [fiche Kryptex](https://pool.kryptex.com/device/asic/bitmain/antminer-x9)
- [Attaque de Verge, The Register](https://www.theregister.com/2018/04/06/verge_cryptocoin_gets_hacked_devs_go_fork_themselves/)
- [Selfish mining de Qubic sur Monero](https://arxiv.org/abs/2512.01437v2) : le danger existe aussi
  sur RandomX, avec 23 à 34 % de la puissance
- [ASERT, spécification Bitcoin Cash](https://upgradespecs.bitcoincashnode.org/2020-11-15-asert),
  [analyse formelle](https://eprint.iacr.org/2021/143)
- [Prix du minage, août 2026](https://hashrateindex.com/blog/hashrate-index-roundup-august-17-2026/)
- [NMMiner](https://github.com/NMminer1024/NMMiner)
