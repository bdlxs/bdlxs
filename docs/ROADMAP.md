# Feuille de route

État au 23/12/2026.

## Fait

- Réseau principal lancé le 22/12/2026, deux nœuds, un Bitaxe.
- Étude, simulateur et comparaison des règles de difficulté.
- ASERT, secours et protection de 2 h, en regtest seulement.
- Portefeuille graphique avec mot de passe.
- Documents : règles, menaces, sécurité, mesures, minage, réseaux de test.

## Prêt, à installer après accord

1. Portefeuille : corrections de la relecture (branche `portefeuille-graphique`).
2. Serveur de minage plus solide (branche `serveur-minage`).

Aucun des deux ne change les règles. La branche `integration` les réunit avec la protection de 2 h,
pour les essais.

## Ensuite

| Phase | Contenu | Bloqué par |
|---|---|---|
| F | Essais NerdQaxe, NerdMiner, BDLMiner | le matériel |
| G | Réseau de test privé | l'accord sur [TESTNET_PLAN.md](TESTNET_PLAN.md) |
| H | Attaques volontaires sur ce réseau | G |
| I | Relecture par une personne extérieure | H, et trouver cette personne |
| J | Réseau de test public | I |
| K | Activation sur le réseau principal | J, et l'accord sur la hauteur |

## Décisions qui reviennent au propriétaire

1. Lancer le réseau de test privé, et avec quel mineur ?
2. Vouloir la protection de 2 h sur le réseau principal ? Elle arrête les blocs cachés, mais deux groupes
   de nœuds séparés longtemps devront être réunis à la main.
3. Qui d'autre peut tenir un nœud, ailleurs que dans la maison ?
4. Construire un pool avec partage pour les ESP32 ? Il garderait l'argent des autres, avec les
   responsabilités que cela implique.

## Pas prévu

- Un algorithme de minage inventé pour l'occasion.
- Des points de contrôle permanents ou une clé d'administrateur.
- Présenter BDLXS comme résistante aux ASIC, ou promettre une valeur.
