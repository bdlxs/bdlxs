# Dossier pour la relecture humaine

Merci de votre aide. BDLXS (BXL) est une petite monnaie SHA-256d expérimentale, sans valeur, écrite en
Rust en partant de zéro et inspirée de Bitcoin. **Le code a été écrit par une IA et relu par d'autres IA.
Aucun humain compétent ne l'a encore examiné.** Les nouvelles règles
sont activées sur le réseau principal depuis le bloc 2100 : y trouver un défaut est un résultat utile.

## La question

Peut-on garder sur le réseau principal :

1. ASERT (demi-vie 1 h), hausse limitée à 20 % par bloc, avec un « secours » qui double la cible après
   20 min sans bloc, puis toutes les 10 min ;
2. une règle locale qui rend définitif un bloc connu depuis 2 h ?

Description : [DIFFICULTY_ALGORITHM.md](DIFFICULTY_ALGORITHM.md). Règles actuelles :
[CONSENSUS_SPEC.md](CONSENSUS_SPEC.md). Simulations : `research/sim/`.

## Par où commencer

| Priorité | Fichier | Ce qu'il faut chercher |
|---|---|---|
| 1 | `src/consensus.rs` | calcul de la difficulté, heures, passage d'une règle à l'autre |
| 1 | `src/finality.rs`, `src/headertree.rs` | choix de la chaîne, séparation durable, blocage |
| 2 | `src/chainstate.rs`, `src/utxo_db.rs` | création de monnaie, double dépense, arrêt brutal |
| 2 | `src/peerlogic.rs`, `src/net.rs` | saturation, isolement d'un nœud |
| 3 | `src/wallet.rs`, `src/walletlock.rs` | perte ou fuite de clés |

## Questions précises

1. Le secours rend un bloc facile après une longue attente. Un mineur a-t-il intérêt à mentir sur l'heure
   (120 s d'avance permises) ou à retenir un bloc ?
2. Le travail d'un bloc de secours est-il compté justement face à une chaîne normale ?
3. La règle des 2 h peut-elle séparer durablement un réseau sain ? À quel coût pour un attaquant ?
4. Un nœud neuf, ou longtemps éteint, peut-il être trompé sur la bonne chaîne ?
5. LWMA puis ASERT au bloc choisi : un mineur peut-il fausser le point de départ ?
6. Quelles différences avec les règles de script de Bitcoin avons-nous manquées ?

## Nos écarts avec les conseils connus

Comparaison avec le [résumé de zawy12](https://github.com/zawy12/difficulty-algorithms/issues/76), référence sur ces
algorithmes (lu le 24/12/2026) :

| Conseil | Nouvelle règle | Règle actuelle (LWMA) |
|---|---|---|
| Heure locale seulement, jamais celle des pairs | suivi | suivi |
| Heure toujours après celle du parent | suivi | **non** : médiane des 11 ; le calcul rend les heures croissantes |
| Avance permise : une fraction du temps de bloc | **non** : 120 s, soit 2 blocs | **non** : 600 s, soit 10 blocs |
| Aucune limite qui modifie le résultat du calcul | **non** : hausse de 20 % par bloc au plus, et secours | **non** : intervalles plafonnés à 6 blocs |
| Lissage sur 1 à 2 jours | **non** : demi-vie de 1 h | **non** : 60 blocs |

Les trois écarts de la nouvelle règle sont voulus (petite chaîne, puissance très variable), mais ce sont les
premiers points à contester.

## Essayer

```sh
cargo test --release
cargo build --release --examples
for t in regtest p2p bad_input split choose restore; do python3 tests/e2e_$t.py; done
./target/release/monnaie --node --testnet --datadir /tmp/bdlxs-test
```

Le réseau de test part en LWMA et passe à ASERT au bloc 300. Voir [TESTNET_PLAN.md](TESTNET_PLAN.md).

## Déjà connu

Voir [THREAT_MODEL.md](THREAT_MODEL.md) et [SECURITY_ANALYSIS.md](SECURITY_ANALYSIS.md). En particulier : l'attaque
à 51 % coûte presque rien, le RPC local n'a pas de mot de passe et Stratum V1 n'est pas chiffré.

## Rendre l'avis

Pour chaque défaut : l'endroit, comment le provoquer, l'effet, la gravité. À la fin, une réponse claire :
**garder, corriger, ou remplacer**.
