# Activer les nouvelles règles sur le réseau principal

État au 24/12/2026 : **prêt, éteint**. Le code est dans le programme, avec les réglages du réseau de
test. Sur le réseau principal, les deux réglages valent « jamais ».

| Réglage (`src/params.rs`, `MAIN`) | Aujourd'hui | À l'activation |
|---|---|---|
| `asert_height` | `None` | hauteur choisie : ASERT, secours, heure d'un bloc à 120 s d'avance au plus |
| `max_split` | `None` | `Some(7_200)` : un bloc connu depuis 2 h devient définitif |

Un essai automatique échoue si l'un des deux change : il faut donc le modifier exprès.

## Avant

- [ ] Sept jours d'essais privés réussis (`essais.py bilan`), incidents compris.
- [ ] Relecture par une personne qui connaît Bitcoin ([RELECTURE.md](RELECTURE.md)), défauts corrigés.
- [ ] Trente jours sur un réseau de test avec d'autres personnes.
- [ ] Accord du propriétaire sur la hauteur.

Plus on attend, plus il y a de nœuds à mettre à jour. Tant qu'il n'y a que les nôtres, l'opération est
simple : c'est pourquoi il faut la faire **avant** d'inviter du monde sur le réseau principal.

## Le jour venu

1. Choisir une hauteur au moins deux semaines plus loin (environ 20 000 blocs).
2. Changer les deux réglages et l'essai, publier la version.
3. Installer sur le nœud de secours, vérifier qu'il suit la chaîne, puis sur le nœud principal.
4. Vérifier que tous les nœuds connus sont à jour **avant** la hauteur.
5. Rester présent au passage : même bloc partout, blocs réguliers.

La protection de 2 h s'applique dès l'installation, pas à la hauteur choisie. Elle ne rend aucun bloc
invalide, mais un nœud à jour peut refuser une chaîne qu'un ancien nœud accepte.

## En cas de problème

- **Avant la hauteur** : revenir à la version précédente suffit.
- **Après** : revenir en arrière sépare le réseau. Il faut choisir à la main une chaîne commune et
  perdre les blocs de l'autre. D'où les essais.
- **Un nœud oublié** à l'ancienne version refuse les nouveaux blocs et s'arrête d'avancer. Le mettre à
  jour, avec un dossier de données neuf s'il le demande (garder `wallet.json`).
