# Règles de consensus de BDLXS (réseau principal)

> **Version 1.3.0 : le rythme lent du bloc 23 000 est annulé.** Ce qui le décrit ci-dessous ne s'applique pas au réseau principal.

> **Version 1.4.0 : les règles changent au bloc 10 000**, voir [Dès le bloc 10 000](#dès-le-bloc-10-000).

> **Version 1.5.1 : RandomX en plus de SHA-256d au bloc 10 100**, voir [Dès le bloc 10 100](#dès-le-bloc-10-100--blocs-randomx).

Ce que tout nœud doit vérifier pour rester sur la même chaîne. À jour le 24/12/2026
(version 1.2.0). En cas de doute, le code fait foi. **La difficulté change au bloc 2100** : LWMA
avant, ASERT et secours ensuite. **Le rythme et la récompense changent au bloc 23 000.** Raisons : [DIFFICULTY_ALGORITHM.md](DIFFICULTY_ALGORITHM.md).

## Monnaie

| Règle | Valeur |
|---|---|
| Unité | 1 BXL = 100 000 000 unités |
| Récompense jusqu'au bloc 22 999 | 50 BXL |
| Récompense dès le bloc 23 000 | 21 000 BXL, divisée par deux tous les 4 ans environ (calcul ci-dessous) |
| Total | un peu moins de 210 240 000 BXL |
| Récompense de minage dépensable | 100 blocs après ; 10 si elle est dépensée dans le bloc 23 000 ou un suivant |
| Pièces créées hors minage | aucune ; la sortie du genesis n'est pas dépensable |

Soit `r(n) = 50 BXL div 2^(n div 2 102 400)`. Le bloc `h` crée `r(h)` avant 23 000. Dès 23 000, il crée la somme des
`r(n)` pour les 420 valeurs de `n` à partir de `23 000 + 420 × (h - 23 000)`. La première moitié tombe donc dans le bloc
27 950, qui paie chaque part à son prix.

Une récompense vaut au plus la subvention plus les frais du bloc (`bad-cb-amount`). Elle peut valoir
moins : la différence est perdue pour toujours.

## Genesis

- Hash : `00000000bc5af3eaeb3645bd8112dfcd58c3b6ef57817a5adf18a9829cdd267e`
- Heure : 1797938362 (22/12/2026 11:19:22 UTC), bits `1d00ffff`, nonce 2161818382

## En-tête (80 octets, comme Bitcoin)

1. **Version** : les 3 bits de tête valent `001` (`bad-version`). Les autres sont libres : les mineurs
   peuvent rouler les bits 13 à 28.
2. **Difficulté** : `bits` est exactement la valeur calculée ci-dessous (`bad-diffbits`).
3. **Preuve de travail** : SHA-256d de l'en-tête, au plus la cible (`high-hash`).
4. **Heure** : strictement après la médiane des 11 blocs précédents (`time-too-old`), et au plus
   600 s après l'horloge du nœud (`time-too-new`, le bloc peut être accepté plus tard). Dès le bloc
   2100 : aussi strictement après le bloc précédent, et au plus 120 s après l'horloge.

### Difficulté jusqu'au bloc 2099 : LWMA-1

- Blocs 1 à 60 : `1b04b0ed` (difficulté 13 970 environ).
- Ensuite, avec `N = 60` et `T = 60` s, sur les 60 blocs précédents :
  - heures rendues croissantes : `h(i) = max(heure du bloc i, h(i-1) + 1)` ;
  - intervalle `s(i) = min(h(i) - h(i-1), 6 × T)` ;
  - `S = Σ i × s(i)`, pour `i` de 1 (le plus ancien) à 60, au moins 1 ;
  - `M = Σ (cible(i) div 60)` ;
  - `K = 60 × 61 × 60 / 2 = 109 800` ;
  - `cible = (M div K) × S`, au plus celle de `1d00ffff`, arrondie au format compact.
- Divisions entières, dans cet ordre exact : un autre ordre donne parfois un autre résultat.

### Difficulté dès le bloc 2100 : ASERT et secours

L'ancre est le bloc 2099, avec la difficulté que LWMA donnait au bloc 2100. Pour le bloc suivant un parent de
hauteur `h` et d'heure `t` :

1. `retard = t - heure de l'ancre - 60 × (h - 2099)` ; `cible = cible de l'ancre × 2^(retard / 3600)`, avec le
   calcul entier `aserti3-2d` de Bitcoin Cash ;
2. la cible vaut au moins `(cible du parent div 6) × 5` : la difficulté monte d'au plus 20 % par bloc ;
3. secours, avec `e` = heure du bloc moins `t` : si `e > 1200`, la cible double `1 + (e - 1200) div 600` fois ;
4. jamais plus facile que `1d00ffff`.

La cible est arrondie au format compact après chaque étape.

### Dès le bloc 10 000

- Récompense : `25 BXL div 2^(h div 2 102 400)`. Total : un peu moins de 105 370 000 BXL.
- Du bloc 10 000 au bloc 10 299, la limite de l'étape 4 est `1a01ad7d` (difficulté 10 000 044).
  Elle borne aussi les étapes 1 à 3, secours compris.
- Dès le bloc 10 001, l'étape 1 part du parent et non plus du bloc 2099 :
  `retard = heure du bloc h - 1 - heure du bloc h - 2 - 60`, appliqué à la cible du bloc `h - 1`. Avec une ancre fixe, le
  retard pris au minimum s'ajouterait sans fin et la difficulté ne remonterait plus.
- Un bloc définitif a aussi 6 blocs au-dessus de lui (règle locale, pas du consensus).

### Dès le bloc 10 100 : blocs RandomX

`R` = 10 100 sur le réseau principal, jamais sur le réseau de test. En regtest : `--randomx-height R`.

Dès le bloc `R`, les bits 8 à 11 de la version disent l'algorithme : `0` pour SHA-256d, `0x0200` pour RandomX, toute autre
valeur est refusée (`bad-algo`).

- **Jamais deux de suite** : le parent d'un bloc RandomX est un bloc SHA-256d (`randomx-twice`).
- **Preuve** : `rx/0` de 76 octets, au plus la cible, lu en petit-boutiste (`high-hash`). Ces octets sont `BXLRX01`, puis le
  SHA-256d de l'en-tête avec un nonce nul (32 octets), le nonce (4 octets, petit-boutiste), et 33 zéros. L'identifiant du
  bloc reste le SHA-256d de son en-tête.
- **Graine** du bloc `h` : l'identifiant du bloc `2048 × ((h - 65) div 2048)` de la même branche, le genesis avant le bloc
  2113. Elle change donc 65 blocs après chaque multiple de 2048.
- **Difficulté SHA-256d** : calculée sur les seuls blocs SHA-256d, comme si les blocs RandomX n'existaient pas.
- **Difficulté RandomX** : un tour commence au bloc SHA-256d qui suit un bloc RandomX, et vise une minute. Avec le dernier
  bloc RandomX : `retard = son heure - début de son tour - 60`, `cible = sa cible × 2^(retard / 600)`, au plus 20 % plus dur,
  puis le secours de l'étape 3, compté depuis le début du tour en cours. Jamais plus facile que `1f080000` (8 192 calculs).
  Sans bloc RandomX dans les 60 derniers blocs : cette limite.
- **Travail** : aucun pour un bloc RandomX. SHA-256d seul départage les branches ; un bloc RandomX prolonge seulement la
  chaîne que le nœud suit déjà, le premier reçu l'emporte.
- Récompense et maturité inchangées. Un bloc définitif a 12 blocs au-dessus de lui au lieu de 6 (règle locale).

### Dès le bloc 10 300 : minimum SHA-256d abaissé

Sur le réseau principal, la limite SHA-256d devient `1b00a7c5`, la plus grande cible compacte de difficulté
au moins 100 000. ASERT, le plafond de hausse et le secours utilisent cette limite à la hauteur du bloc candidat.
La règle s'applique uniquement à SHA-256d sur le réseau principal.

**Tous les nœuds doivent passer en 1.5.3 avant le bloc 10 300.** La règle est assouplie. Dès qu'un bloc a une
cible plus facile que l'ancienne limite, les anciens nœuds le refusent et la chaîne se sépare. Quand les mineurs
sont peu nombreux, un minimum plus bas permet d'attaquer la chaîne avec moins de travail SHA-256d.

### Dès le bloc 23 000 (annulé)

Mêmes étapes, avec d'autres valeurs. L'ancre est le bloc 22 999, avec la cible que l'étape 1 donnait au bloc 23 000,
divisée par 420 (division entière, au format compact) :

1. `retard = t - heure de l'ancre - 25 200 × (h - 22 999)` ; `2^(retard / 172 800)` ;
2. pour le bloc 23 000 seulement, la cible du parent est d'abord divisée par 420 (au format compact) ;
3. si `e > 172 800`, la cible double `1 + (e - 172 800) div 86 400` fois.

## Bloc

- Une seule récompense, en tête (`bad-cb-missing`, `bad-cb-multiple`).
- Racine de Merkle exacte, sans doublon caché (`bad-txnmrklroot`, `bad-txns-duplicate`).
- Poids d'au plus 4 000 000 (BIP141), et au plus 80 000 de coût de signatures (`bad-blk-sigops`).
- Le script de la récompense commence par la hauteur du bloc (BIP34) et fait de 2 à 100 octets.
- SegWit actif dès le départ : si une transaction a un témoin, la récompense porte l'engagement BIP141.

## Transactions

- Au moins une entrée et une sortie ; aucune entrée en double.
- Chaque sortie, et leur somme, entre 0 et 210 240 000 BXL.
- Chaque pièce dépensée existe ; la somme des entrées couvre celle des sorties.
- Aucune transaction n'écrase une pièce non dépensée (BIP30).
- `nLockTime` comparé à la médiane des 11 blocs précédents (BIP113) ; `nSequence` selon BIP68.
- Scripts vérifiés avec P2SH, DERSIG, CLTV, CSV, NULLDUMMY et SegWit v0. **Pas de Taproot** : une
  sortie SegWit v1 ou plus est dépensable par n'importe qui, comme sur Bitcoin avant Taproot. Ne pas
  en envoyer.

## Choix de la chaîne

La chaîne valide qui a le plus de travail, soit la somme des `2^256 / (cible + 1)` de ses blocs SHA-256d. À égalité, la
première reçue. Aucun point de contrôle, aucune clé d'administrateur.

Exception locale : un bloc que le nœud a depuis 2 h, avec d'autres nœuds connectés, devient définitif. Dès le bloc
23 000, il lui faut aussi 6 blocs au-dessus. Une
chaîne plus lourde qui l'efface est refusée, sauf choix à la main (`monnaie chain choose`). Aucun bloc ne
devient invalide pour autant.

## Ce qui n'est pas du consensus

Frais minimum, taille d'une transaction relayée (400 000 de poids), poussière, file d'attente, nombre
de connexions : chaque nœud choisit. Un bloc qui ne les suit pas reste valide.

## Changer une règle

Rendre valide un bloc refusé aujourd'hui sépare les anciens nœuds des nouveaux. Un changement demande donc : accord
du propriétaire, version publiée à l'avance, hauteur d'activation annoncée, et blocs passés vérifiés
avec les anciennes règles. Le genesis ne change jamais.
