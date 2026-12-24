# Versions

## 1.0.0

Première version publique. **Expérimentale : BXL n'a aucune valeur, et aucun humain spécialiste n'a encore
relu ce code, écrit avec l'aide d'une IA.**

- Nœud complet, serveur de minage solo (Stratum V1) et portefeuille en ligne de commande, en un programme.
- Portefeuille graphique, avec mot de passe.
- Au bloc 2100 : nouvelle difficulté (ASERT et secours), pour que la chaîne ne reste pas bloquée après le départ
  d'une grosse ferme.
- Un bloc connu depuis 2 h devient définitif sur un nœud bien relié.
- `--trusted-block` et avertissement quand un nœud neuf voit deux chaînes qui se contredisent.
- `--testnet` : réseau de test, sans valeur.

Tous les nœuds doivent avoir au moins cette version avant le bloc 2100.
