# Activation des nouvelles règles sur le réseau principal

> **Version 1.3.0 : le rythme lent du bloc 23 000 est annulé.** Ce qui le décrit ci-dessous ne s'applique pas au réseau principal.

> **Version 1.4.0, décidée par le propriétaire le 27/12/2026** : `hard` = bloc 10 000 (vers le 29 décembre 2026), 25 BXL
> par bloc et difficulté 10 millions au moins. Tous les nœuds, pools et portefeuilles doivent être en 1.4.0 avant ce
> bloc. Essayé en tests et en simulation, pas sur le réseau de test.

> **Version 1.5.1, décidée par le propriétaire le 28/12/2026** : `cpu` = bloc 10 100, blocs RandomX en plus de SHA-256d. Tous
> les nœuds, pools et portefeuilles doivent être en 1.5.1 avant ce bloc. Essayé en tests et entre nœuds regtest avec XMRig.

> **Version 1.5.3, bloc 10 300**. Sur le réseau principal, `eased` fixe le nouveau minimum SHA-256d à environ
> 100 000 (`1b00a7c5`), secours compris. **Tous les nœuds doivent passer en 1.5.3 avant le bloc 10 300.** Cette règle
> assouplie sépare la chaîne dès qu'un bloc dépasse l'ancienne limite et que les anciens nœuds le refusent.
> Si les mineurs sont peu nombreux, le minimum abaissé réduit le travail nécessaire pour attaquer la chaîne.

**Décidée par le propriétaire le 24/12/2026**, avant la fin des essais et sans relecture humaine. Le réseau ne
comptait alors que ses deux nœuds.

| Réglage (`src/params.rs`, `MAIN`) | Valeur | Effet |
|---|---|---|
| `max_split` | 7 200 | dès l'installation : un bloc connu depuis 2 h devient définitif |
| `asert_height` | 2 100 | au bloc 2100 : ASERT, secours, heure d'un bloc à 120 s d'avance au plus |
| `slow_height` | 23 000 | au bloc 23 000 (vers le 7 janvier 2027) : 7 h et 21 000 BXL par bloc, voir [Rythme lent](DIFFICULTY_ALGORITHM.md) |

**Avant le bloc 23 000**, tous les nœuds, pools et portefeuilles doivent être en version 1.2.0 ou plus récente. Les
autres refuseront la suite de la chaîne. Ce changement a été essayé en simulation et entre nœuds regtest, pas sur le
réseau de test.

## Avant le bloc 2100

Revenir à la version précédente suffit : `monnaie-8912af6`, gardée à côté du programme sur chaque machine.

## Après

- Revenir en arrière séparerait le réseau et ferait perdre des blocs. **Ne plus changer la hauteur.**
- Un nœud resté à une ancienne version refuse les nouveaux blocs et n'avance plus. Le mettre à jour, avec un
  dossier de données neuf s'il le demande (garder `wallet.json`).
- Si deux groupes de nœuds restent séparés plus de 2 h : `monnaie chain list`, puis `monnaie chain choose HASH` sur
  les nœuds du groupe qui rejoint l'autre.
