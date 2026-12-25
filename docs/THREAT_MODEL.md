# Ce qui menace BDLXS, et ce qui l'arrête

> **Version 1.3.0 : le rythme lent du bloc 23 000 est annulé.** Ce qui le décrit ci-dessous ne s'applique pas au réseau principal.

État au 24/12/2026. « Installé » : sur les deux vrais nœuds. « Prêt » : programmé et testé, pas installé.

**À retenir : BDLXS est aujourd'hui protégée surtout par son absence de valeur.** N'importe qui peut
louer plus de puissance que tout le réseau pour quelques centimes. Aucun réglage ne corrige cela.

## Ce qu'on protège

1. Les pièces de chacun : sans la clé, personne ne les dépense.
2. La règle des 210 240 000 BXL : personne n'en crée à côté du minage.
3. L'historique : un paiement confirmé le reste.
4. La disponibilité : la chaîne avance, le nœud répond.

Les points 1 et 2 tiennent même face à une majorité de la puissance : chaque nœud vérifie tout.
**Les points 3 et 4 non.**

## Attaques sur la chaîne

| Attaque | Effet | État |
|---|---|---|
| Louer plus de puissance que le réseau (51 %) | Annuler ses propres paiements, refaire des heures d'histoire | **Limité, pas empêché.** Un paiement connu depuis 2 h (et 6 blocs dès le bloc 23 000) ne s'annule plus sur un nœud bien relié ; portefeuilles et site disent ce qui n'est pas encore définitif. Restent possibles : annuler un paiement plus récent, prendre les récompenses, refuser des transactions |
| Ferme de passage, qui part ensuite | Chaîne figée des jours ou des semaines | Installé, actif au bloc 2100 : ASERT et secours. **Pas encore éprouvé en conditions réelles** |
| Bloc caché publié plus tard | Des heures de blocs effacées | Installé : protection de 2 h |
| Heures truquées | Difficulté faussée | LWMA avec heures croissantes et intervalles plafonnés ; pas d'emballement dans le simulateur |
| Minage égoïste | Un gros mineur prend plus que sa part | Pas de parade particulière |
| Refus d'inclure une transaction | Paiement retardé | Un autre mineur l'inclut, s'il y en a un |

La protection de 2 h a un prix : deux groupes de nœuds séparés plus de 2 h ne se rejoignent pas
seuls. Le détail est dans [DIFFICULTY_ALGORITHM.md](DIFFICULTY_ALGORITHM.md).

## Attaques sur un nœud par Internet (port 39735)

| Attaque | Parade |
|---|---|
| Blocs ou transactions invalides | Tout est vérifié ; pair coupé et banni 24 h quand la faute est certaine |
| Remplir la mémoire | Limites sur les messages, les files, les transactions, les branches et les en-têtes |
| Prendre toutes les places | 32 connexions entrantes, 4 par adresse IP |
| Tromper un nœud neuf avec une fausse chaîne | Prêt, pas installé : avertissement et `--trusted-block` |
| Entourer un nœud de faux voisins | Prêt, pas installé : des inconnus seuls ne rendent aucun bloc définitif. Carnet d'adresses limité par groupe de réseaux ; protection partielle, surtout avec si peu de vrais nœuds |
| Message mal formé qui arrête le nœud | Défaut trouvé et corrigé le 23/12/2026 |

Une attaque qui sature la ligne Internet de la maison n'a pas de parade dans le logiciel.

## Attaques dans la maison

| Attaque | Parade |
|---|---|
| Commandes du nœud (port 39736) | Écoute sur la machine seulement. **Ne jamais ouvrir ce port sur la box** |
| Serveur de minage (port 39737) | Réservé au réseau local. Installé : parts en double refusées, nombre de connexions limité, mineur bloqué coupé |
| Voisin de réseau qui détourne le minage | Aucune : Stratum V1 n'est ni chiffré ni signé. Ne brancher que des appareils de confiance |

## Attaques sur le portefeuille

| Attaque | Parade |
|---|---|
| Vol du fichier ou d'une sauvegarde | Mot de passe (Argon2id, XChaCha20-Poly1305). Un mot de passe faible reste devinable |
| Programme espion sur la machine | **Aucune** : il lit le mot de passe quand il est tapé |
| Adresse remplacée dans le fichier | Vue au prochain mot de passe seulement |
| Panne de disque | Sauvegarde sur un autre support ; le programme rappelle quand elle est périmée |
| Mot de passe oublié | **Aucune** : les pièces sont perdues |

## Dépendance à une seule personne

Un propriétaire, deux nœuds dans la même maison, un seul mineur : une panne de courant ou d'Internet
arrête tout. Le code et sa clé de publication sont aussi dans une seule main. Des nœuds tenus par
d'autres, ailleurs, sont la vraie réponse.
