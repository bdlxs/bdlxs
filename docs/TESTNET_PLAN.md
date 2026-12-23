# Plan des réseaux de test

But : essayer ASERT, le secours et la protection de 2 h avec de vraies machines et du vrai temps, avant
de décider pour le réseau principal. **Proposition, à valider par le propriétaire.** Rien n'est lancé.

## Pourquoi pas le regtest

Le regtest sert aux essais automatiques : sa difficulté est presque nulle, chacun y crée des blocs à la
demande, et la règle dépend d'une option au lancement. Un réseau de test doit avoir ses propres
paramètres, fixes et identiques pour tous.

## À programmer d'abord

Un troisième réseau, `--testnet`, sans toucher aux deux autres :

| Paramètre | Proposition |
|---|---|
| Ports | 59735 (nœuds), 59736 (commandes), 59737 (minage) |
| Adresses | `tbxl1…` |
| Identifiant de réseau et genesis | neufs |
| Difficulté | LWMA jusqu'au bloc 299, ASERT et secours à partir du bloc 300 |
| Protection de 2 h | active dès le départ |
| Pièces | sans valeur ; le réseau peut être remis à zéro |

Commencer en LWMA permet d'essayer aussi le passage d'une règle à l'autre, sur le modèle de ce qui
serait fait sur le réseau principal.

## Étape 1 : réseau privé (nos machines)

Durée : 7 jours au moins. Matériel : le PC, le mini PC, un Bitaxe.

| Essai | Réussi si |
|---|---|
| Passage au bloc 300 | aucun nœud ne se sépare |
| Marche normale, 48 h | 55 à 65 s par bloc en moyenne |
| Bitaxe débranché 3 h, puis rebranché | la chaîne repart seule |
| Arrêt brutal de chaque nœud (prise débranchée) | il reprend sans aide |
| Nœuds séparés 1 h, puis réunis | ils se rejoignent seuls |
| Nœuds séparés 3 h, puis réunis | l'avertissement apparaît, le choix à la main marche |
| Bloc caché 3 h, puis publié | refusé |
| Horloge d'un nœud décalée de 5 min | l'avertissement apparaît |
| Un nœud resté à l'ancienne version | son comportement est connu et noté |

Pendant ce temps, le Bitaxe ne mine plus le réseau principal, **qui s'arrête**. Il faut donc un
deuxième mineur, ou accepter cette pause.

## Étape 2 : attaques volontaires

Sur ce réseau privé seulement, avec de la puissance à nous : ferme simulée, heures truquées, minage
égoïste, faux voisins, messages absurdes. Chaque défaut trouvé reçoit un essai automatique, et l'étape
1 recommence.

## Étape 3 : relecture humaine

Une personne qui connaît Bitcoin relit la règle, le code et les résultats.

## Étape 4 : réseau public de test

Au moins 30 jours et 5 nœuds, dont 3 tenus par d'autres personnes. Appareils à essayer : NerdQaxe,
NerdMiner et BDLMiner en plus du Bitaxe.

## Avant le réseau principal

Toutes les étapes réussies, tous les nœuds connus à jour, une hauteur annoncée au moins deux semaines
à l'avance, et l'accord écrit du propriétaire. Sinon, on attend.
