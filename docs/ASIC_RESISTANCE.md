# Minage domestique et résistance à la centralisation : audit et choix

État : **phases A et B (audit, étude comparative)**. Aucune règle de consensus n'est modifiée.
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

La difficulté monte en moins d'une heure, puis la ferme part et la laisse très haute.
`research/difficulty_shock.py` (médianes de 12 tirages, réseau de 1,1 TH/s) :

| Choc | Règle | Plus long trou entre deux blocs | Retour à la normale (± 50 %) |
|---|---|---:|---:|
| 200 TH/s pendant 1 h | LWMA actuel | 4,6 h | 27 h |
| | ASERT, demi-vie 1 h | 2,7 h | 7 h |
| 20 PH/s pendant 1 h | LWMA actuel | **546 h (23 jours)** | 2 867 h (4 mois) |
| | ASERT, demi-vie 1 h | 131 h | 133 h |
| | ASERT, demi-vie 6 h | 21 h | 72 h |
| Départ de 99 % | LWMA actuel | 3,0 h | 19 h |
| | ASERT, demi-vie 1 h | 2,8 h | 7 h |

ASERT aide beaucoup mais ne suffit pas seul, et laisse la ferme prendre plus de blocs pendant son
passage (853 en une heure avec 1 h de demi-vie, 4 008 avec 6 h, contre 206 avec LWMA).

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
  Myriadcoin) et deux algorithmes à 50 %, un attaquant sur SHA-256d seul doit avoir environ
  4 fois la puissance SHA honnête au lieu de 1 (estimation, difficulté de l'autre algorithme
  supposée figée). Une ferme de 20 PH/s en a 18 000 fois plus que nous.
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

## 4. Recommandation

**A maintenant, B seulement si le simulateur le justifie, C écartée pour la chaîne principale.**

1. Réparer la difficulté : c'est le danger réel. Comparer ASERT, plusieurs demi-vies, et un
   mécanisme de secours quand aucun bloc n'arrive, y compris ses abus possibles.
2. Construire la pool domestique (PPLNS, parts fractionnaires, refus des doublons). Aucun
   changement de consensus. Une limite de 10 TH/s par connexion resterait une politique de pool,
   contournable en ouvrant plusieurs connexions.
3. Simuler B. Critères pour continuer : aucune chaîne figée dans les scénarios, attaque plus chère
   qu'avec A dans tous les cas étudiés, synchronisation acceptable sur un petit PC.

Tout changement de difficulté est un hard fork : activation à une hauteur annoncée, blocs passés
validés avec les règles actuelles, genesis intact. C'est aujourd'hui, avant l'arrivée d'autres
nœuds, que cela coûte le moins.

## 5. Plan

| Phase | Contenu | Consensus modifié ? |
|---|---|---|
| A, B | ce document | non |
| C | simulateur : difficulté, attaques, options A et B | non |
| D | `CONSENSUS_SPEC.md`, `DIFFICULTY_ALGORITHM.md`, `THREAT_MODEL.md` | non |
| — | **validation du propriétaire** | — |
| E | règle choisie, en regtest seulement | regtest |
| F | pool domestique, essais Bitaxe et ESP32 | non |
| G à I | testnet privé, essais adverses, relecture indépendante | testnet |
| J, K | testnet public, puis activation à une hauteur annoncée | principal, sur accord |

Fichiers qui changeraient. Difficulté : `consensus.rs`, `params.rs`. Multi-PoW en plus :
`header.rs`, `pow.rs`, `headertree.rs` (travail), `mining.rs`, `pool.rs`, `p2p.rs`. Pool :
`pool.rs` et un module de comptabilité.

## 6. Limites de cette étude

Modèle de choc simplifié : horodatages honnêtes, un seul mineur à la fois, pas de réseau. Prix et
puissances issus d'annonces et de sites spécialisés, non mesurés. Aucun essai matériel n'a été fait
pour ce document. Le coût exact d'une attaque sur B reste à simuler.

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
