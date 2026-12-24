# Sécurité : ce qui a été vérifié, trouvé et laissé

État au 24/12/2026. À lire avec [THREAT_MODEL.md](THREAT_MODEL.md).

**Aucun professionnel de la sécurité n'a examiné ce projet.** Les « relectures indépendantes » ont été
faites par une IA séparée, qui n'avait pas écrit le code. Elles trouvent de vrais défauts, mais ne
remplacent pas un audit humain. À faire avant que BXL ait une valeur.

## Relectures et défauts marquants

| Partie | Défaut le plus grave trouvé | Suite |
|---|---|---|
| Messages reçus | Un champ hexadécimal mal formé arrêtait le nœud | Corrigé, installé (`8912af6`) |
| Difficulté à l'essai | Remplacer un bloc de secours coûtait moins cher que miner | Corrigé, installé |
| Difficulté à l'essai | Un bloc caché effaçait des heures de chaîne | Protection de 2 h, installée |
| Choix manuel de chaîne | Choix perdu ou nœud bloqué après un arrêt brutal | Corrigé, installé |
| Portefeuille | Fenêtre et ligne de commande ensemble : clés effacées | Corrigé, pas installé |
| Portefeuille | Changement de mot de passe annoncé en échec alors qu'il était fait | Corrigé, pas installé |
| Portefeuille | Ctrl+Z faisait revenir le mot de passe | Corrigé, installé |
| Serveur de minage | Un mineur bloqué arrêtait le service pour tous | Corrigé, installé |

Chaque correction de ces derniers jours a un essai automatique. Pour les corrections du portefeuille
et du serveur de minage du 23/12, les principales ont été retirées une par une dans une copie : les
essais ont échoué à chaque fois, comme il se doit.

## Ce qui protège le consensus

- Scripts, signatures et transactions comparés aux exemples officiels de Bitcoin (`tests/data`).
- ASERT comparé aux 1 320 exemples de Bitcoin Cash.
- La règle LWMA de [CONSENSUS_SPEC.md](CONSENSUS_SPEC.md), recalculée à part à partir du texte, retrouve
  la difficulté des 1 487 premiers blocs de la vraie chaîne, sans écart.
- Une seule implémentation existe : une erreur commune à tous les nœuds ne se verrait pas.

## Faiblesses connues, non corrigées

1. **Attaque à 51 %** : quelques centimes suffisent aujourd'hui.
2. **Chaîne figée après le passage d'une grosse ferme** : vrai jusqu'au bloc 2099.
   Ensuite, ASERT et secours, activés **avant** la fin des essais et sans relecture humaine, par choix du
   propriétaire.
3. **Commandes du nœud sans mot de passe** (sauf le choix de chaîne) : tout programme de la machine
   peut les utiliser. Elles ne donnent pas accès aux clés du portefeuille.
4. **Clés en mémoire** : après un envoi, des copies des clés privées peuvent rester dans la mémoire du
   programme jusqu'à sa fermeture. Il faut déjà contrôler la machine pour les lire.
5. **Stratum V1** ni chiffré ni signé.
6. **Mises à jour** : pas de version signée ; on fait confiance au dépôt et à la personne qui compile.
7. **Failles connues des bibliothèques** : aucune parmi les 341 versions utilisées, d'après la base OSV le
   24/12/2026. Ce contrôle n'est pas encore automatique.
8. **Nœud neuf** : sans bloc de confiance, des pairs qui cachent la bonne chaîne peuvent le tromper.

## Signaler un défaut

Voir [SECURITY.md](../SECURITY.md).
