# Versions

## 1.0.0

Première version publique. **Expérimentale : BXL n'a aucune valeur, et aucun humain spécialiste n'a encore
relu ce code, écrit avec l'aide d'une IA.**

- Nœud complet, serveur de minage solo (Stratum V1) et portefeuille en ligne de commande, en un programme.
- Portefeuille graphique, avec mot de passe, présenté comme Bitcoin Core.
- 24 mots à noter sur papier (BIP39) pour retrouver ses pièces sans fichier.
- Au bloc 2100 : nouvelle difficulté (ASERT et secours), pour que la chaîne ne reste pas bloquée après le départ
  d'une grosse ferme.
- Un bloc connu depuis 2 h devient définitif sur un nœud bien relié.
- `--trusted-block` et avertissement quand un nœud neuf voit deux chaînes qui se contredisent.
- `--relay-listen` et `--only-peers` : être joignable par un relais sans montrer son adresse.
- `--stratum-relay` : porte de minage pour une pool solo publique ; `monnaie web` : site de la pool et
  de la monnaie, avec explorateur de blocs, en français et en anglais, thème clair ou sombre.
- `--testnet` : réseau de test, sans valeur.

Un nœud plus ancien s'arrête au bloc 2100 : il faut le mettre à jour.
