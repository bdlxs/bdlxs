# Feuille de route

État au 24/12/2026.

## Fait

- Réseau principal lancé le 22/12/2026, deux nœuds, un Bitaxe.
- Étude, simulateur et comparaison des règles de difficulté.
- ASERT et secours (au bloc 2100) et protection de 2 h, installés sur le réseau principal le 24/12/2026.
- Serveur de minage plus solide, installé.
- Portefeuille graphique avec mot de passe.
- Documents : règles, menaces, sécurité, mesures, minage, réseaux de test.

## Prêt, à installer après accord

1. Portefeuille : corrections de la relecture (branche `portefeuille-graphique`).

2. Nœud : blocs définitifs seulement s'il est bien relié, avertissement et bloc de confiance pour un nœud neuf
   (branche `finalite`). **À installer avant d'inviter du monde.**

Aucun des deux ne change la validité des blocs.

## Ensuite

| Phase | Contenu | Bloqué par |
|---|---|---|
| F | Essais NerdQaxe, NerdMiner, BDLMiner | le matériel |
| G | Réseau de test privé, 7 jours : installé, voir [TESTNET_PLAN.md](TESTNET_PLAN.md) | le temps |
| H | Attaques volontaires sur ce réseau | G |
| I | Relecture par une personne extérieure : [dossier prêt](RELECTURE.md) | trouver cette personne |
| J | Réseau de test public | I |
| K | [Activation](ACTIVATION.md) sur le réseau principal, avancée par le propriétaire | bloc 2100 |

## Décisions qui reviennent au propriétaire

1. Qui d'autre peut tenir un nœud, ailleurs que dans la maison ?
2. Construire un pool avec partage pour les ESP32 ? Il garderait l'argent des autres, avec les
   responsabilités que cela implique.

## Pas prévu

- Un algorithme de minage inventé pour l'occasion.
- Des points de contrôle permanents ou une clé d'administrateur.
- Présenter BDLXS comme résistante aux ASIC, ou promettre une valeur.
