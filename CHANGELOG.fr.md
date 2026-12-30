# Versions

[English](CHANGELOG.md)

## 1.5.6

Mise à jour facultative si vous avez déjà la 1.5.3 ou une version plus récente : les règles de la monnaie ne changent
pas. Avec une version plus ancienne, mettez à jour avant le bloc 10 300 (voir 1.5.3).

- Portefeuille : les pièces qu'un autre portefeuille avec les mêmes 24 mots (Stack Wallet, par exemple) garde sur ses
  adresses de monnaie rendue sont maintenant retrouvées, affichées et peuvent être envoyées. Dans l'application, pour un
  portefeuille déjà ouvert : Réglages, Mes 24 mots, Chercher plus loin. Dans le portefeuille en ligne, restaurez-le à
  nouveau avec ses mots.

## 1.5.5

Mise à jour facultative si vous avez déjà la 1.5.3 ou la 1.5.4 : les règles de la monnaie ne changent pas. Avec une
version plus ancienne, mettez à jour avant le bloc 10 300 (voir 1.5.3).

- `monnaie --version` (ou `-V`) : affiche la version et s'arrête.

## 1.5.4

Mise à jour facultative si vous avez déjà la 1.5.3 : les règles de la monnaie ne changent pas. Avec une version plus
ancienne, mettez à jour avant le bloc 10 300 (voir 1.5.3).

- `--zmqpubhashblock tcp://IP:PORT` : le nœud prévient tout de suite les logiciels de pool de chaque nouveau bloc, par
  ZeroMQ, avec le nom d'option et le format `hashblock` de Bitcoin Core. Désactivé par défaut.
- `getzmqnotifications` : montre si c'est activé.

## 1.5.3

**Tous les nœuds du réseau principal doivent passer en 1.5.3 avant le bloc 10 300.** La règle de difficulté
SHA-256d est assouplie. Dès qu'un bloc dépasse l'ancienne limite de cible, les anciens nœuds le refusent et la chaîne se sépare.

- Dès le bloc 10 300 sur le réseau principal, le minimum SHA-256d passe d'environ 10 000 000 à environ 100 000
  (`1b00a7c5`), secours compris.
- Quand les mineurs sont peu nombreux et que la difficulté baisse, il faut moins de travail SHA-256d pour attaquer la chaîne.
- Explorateur : une page par transaction, et `gettransaction TXID`.
- Site : un onglet Swap.

## 1.5.2

Mise à jour facultative : les règles de la monnaie ne changent pas. La 1.5.1 suit toujours le réseau.

- `getpeerinfo` : trafic, heure de connexion, version et hauteur de chaque pair, sous les mêmes noms que Bitcoin Core,
  pour que ses outils de suivi puissent les afficher. `addr` et `inbound` ne changent pas.
- `uptime` : durée de marche du nœud, en secondes.
- Le nœud annonce sa vraie version aux autres. Les plus anciens annoncent tous `0.2.0`.

## 1.5.1

**Mise à jour obligatoire avant le bloc 10 100 (vers le 1er janvier 2027).** RandomX commence au bloc 10 100 au lieu du
11 000. Cette version remplace la 1.5.0 : un nœud, une pool ou un portefeuille resté en 1.5.0 ou plus ancien cessera de
suivre le réseau à ce bloc.

- Pour le reste, mêmes règles que la 1.5.0 : voir plus bas, en lisant 10 100 au lieu de 11 000.
- `--cpu-stratum` : les mineurs venus par un relais local sont acceptés, celui qui ne trouve rien pendant dix minutes
  laisse sa place, et les mineurs savent tout de suite que RandomX n'a pas commencé.
- Chaque porte de minage a sa propre commission de 2 %, facultative : `BDL_CPU_FEE_ADDRESS` pour les processeurs,
  `BDL_POOL_FEE_ADDRESS` pour SHA-256d.
- `getsupply` : les pièces qui existent vraiment, comptées dans les sorties non dépensées. Le site les publie sur
  `/api/v1/supply`, `/api/v1/supply/total`, `/api/v1/supply/circulating` et `/api/v1/supply/max`.
- `getnetworkstats` : `supply` donne désormais ce compte réel, et non plus les récompenses prévues.
- Site : une page sur la monnaie, à l'adresse `/coin`.

## 1.5.0

**Mise à jour obligatoire avant le bloc 11 000.** Les nœuds, pools et portefeuilles plus anciens cesseront d'y suivre le
réseau. Le bloc 10 000 demande toujours la 1.4.0 ou plus récente.

- Dès le bloc 11 000, les processeurs ordinaires peuvent miner BXL avec RandomX, en plus de SHA-256d. Jamais deux blocs
  RandomX de suite, même récompense, difficulté séparée. Rien ne change pour les mineurs SHA-256d (Bitaxe et autres).
- Il peut y avoir jusqu'à deux fois plus de blocs, et de pièces, par jour.
- Un nœud prend environ 260 Mio de mémoire en plus dès qu'il y a des blocs RandomX. Blocs définitifs : 12 blocs au-dessus
  au lieu de 6.
- `--cpu-stratum IP:PORT` ouvre une porte de minage solo pour XMRig. L'explorateur montre l'algorithme de chaque bloc.
- Compiler demande maintenant CMake et un compilateur C++.
- Le nœud public de départ est maintenant `node.bdl-pool.com:29650` ; la fenêtre du portefeuille le connaît.

## 1.4.0

**Mise à jour obligatoire avant le bloc 10 000 (vers le 29 décembre 2026).** Les règles de la monnaie changent à ce
bloc. Les nœuds, pools et portefeuilles plus anciens cesseront d'y suivre le réseau.

- 25 BXL par bloc au lieu de 50. Les moitiés suivantes gardent leurs hauteurs : 12,5 BXL au bloc 2 102 400. Maximum :
  un peu moins de 105 370 000 BXL.
- Difficulté de 10 millions au moins, secours compris. Au-dessus, elle suit les mineurs et vise un bloc par minute. Au
  minimum, les blocs sont plus lents : environ 10 minutes avec 70 TH/s, 12 heures avec 1 TH/s.
- Blocs définitifs : 2 h et 6 blocs au-dessus.

## 1.3.0

- Le passage à un bloc toutes les 7 heures (prévu au bloc 23 000) est **annulé** : un bloc par minute et 50 BXL restent la règle. **Mettez à jour avant le bloc 23 000**, sinon votre nœud se retrouvera sur une chaîne séparée.

## 1.2.0

**Mise à jour obligatoire avant le bloc 23 000 (vers le 7 janvier 2027).** Les règles de la monnaie changent à ce
bloc. Les nœuds et portefeuilles plus anciens cesseront d'y suivre le réseau.

- Un bloc toutes les 7 heures environ au lieu d'un par minute. La difficulté monte d'environ 420 fois, vers 10 millions
  avec les mineurs d'aujourd'hui, puis continue de les suivre.
- 21 000 BXL par bloc au lieu de 50 : autant par jour. Les dates des moitiés et le maximum ne changent pas.
- Une récompense de minage se dépense après 10 blocs (environ 3 jours) au lieu de 100.
- Blocs définitifs : 2 h et 6 blocs au-dessus, donc environ 2 jours.
- Les paiements deviennent plus lents : ils attendent le prochain bloc, 7 heures en moyenne, parfois plus d'un jour.
- Site : la récompense d'un bloc vient du nœud, et les temps longs s'affichent en minutes ou en heures.
- Un paiement en attente dans le nœud est renvoyé pendant 14 jours au lieu de 48 h.

## 1.1.2

- Fenêtre du portefeuille : le nœud public de départ a une nouvelle adresse, `pool.bdl-pool.com:53933`. Une fenêtre
  1.1.1 neuve ne trouve pas le réseau toute seule : l'ancienne adresse est en panne depuis le 24 décembre.
- Attaque à 51 % : les portefeuilles montrent les pièces pas encore définitives (environ 2 h), qui peuvent encore être
  annulées. Le site montre le dernier bloc définitif, et avertit pendant 24 h quand 10 blocs ou plus sont remplacés
  d'un coup. Aucune règle de consensus ne change.
- `--rpc-listen` n'accepte que cette machine : les commandes du nœud n'ont pas de mot de passe et ne s'ouvrent jamais
  aux autres.
- Portefeuille en ligne, dans `monnaie web` (`/wallet`) : créer, refaire, recevoir et envoyer depuis un navigateur. Les
  clés, les mots et le mot de passe y restent. Même code, mêmes 24 mots et même fichier que la fenêtre.
- Site : licence, mentions légales, confidentialité et contact.

Les règles de la monnaie n'ont pas changé : un nœud 1.0.0 continue de marcher.

## 1.1.1

- Fenêtre du portefeuille en anglais par défaut, quelle que soit la langue de l'ordinateur. Le français reste dans
  « Settings ».
- Programme en ligne de commande (`monnaie`) : messages et journal du nœud en anglais. `BDLXS_LANG=fr`
  rend le français.
- README, journal des versions et site en anglais par défaut.

Les règles de la monnaie n'ont pas changé : un nœud 1.0.0 continue de marcher.

## 1.1.0

- Portefeuille graphique : il contient son propre nœud, comme Bitcoin Core. Si un nœud tourne déjà sur l'ordinateur, il
  s'en sert. `--rpc` seul désigne un nœud précis et n'en lance jamais.
- Versions prêtes à l'emploi pour Linux et Windows. Celle de Windows est à l'essai : elle n'a tourné que sous Wine.
- Fenêtre en français ou en anglais, au choix dans « Réglages ».
- Onglet « Miner » : ouvre une pool solo sur cet ordinateur, pour ses propres mineurs.
- La porte `--stratum` peut être ouverte sur Internet : les visiteurs y ont des places comptées et des limites.
- Site : téléchargements, annonce de lancement, livre blanc en PDF, et les mêmes pages sous `/bdlxs`.
- Guides en anglais : `docs/GETTING-STARTED.md` et `docs/RUN-A-POOL.md`.

Les règles de la monnaie n'ont pas changé : un nœud 1.0.0 continue de marcher.

## 1.0.1

- Portefeuille graphique : « Les déplacer » ne crée plus une adresse à chaque fois ; les adresses vides sont
  cachées, et chaque adresse montre ce qu'elle contient.
- Site : état de chaque bloc en barre de progression (maturation, mature, orphelin), à la place du nombre
  d'envois.
- Site : un ancien fichier gardé par le navigateur ne décale plus les colonnes après une mise à jour.

Les règles de la monnaie n'ont pas changé : un nœud 1.0.0 continue de marcher.

## 1.0.0

Première version publique. **Expérimentale : BXL n'a aucune valeur, et aucun humain spécialiste n'a encore
relu ce code.**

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
