<img src="gui/assets/bdlxs.png" alt="Logo BDLXS" width="96">

# BDLXS (BXL)

[Site](https://bdl-pool.com) · [Livre blanc](https://bdl-pool.com/whitepaper) · [X](https://x.com/bdlxscoin) · [contact@bdl-pool.com](mailto:contact@bdl-pool.com) ·
[English](README.md)

Une petite monnaie SHA-256d, que l'on peut miner chez soi avec un Bitaxe. Nœud, serveur Stratum solo et
portefeuille en ligne de commande en Rust, dans un seul programme (`monnaie`).

> BXL n'a aucune valeur et rien ne garantit qu'il en ait un jour. N'y mettez pas d'argent.
> Les risques pour le réseau sont décrits dans le
> [modèle de menace](docs/THREAT_MODEL.md) et l’[analyse de sécurité](docs/SECURITY_ANALYSIS.md).

> **Origine** : genesis miné le 22 décembre 2026 à 12 h 19 (heure de Paris). Le créateur a miné seul jusqu'à
> l'ouverture du réseau. Aucune pièce n'a été créée avant le genesis : la coinbase de chaque
> bloc ne peut pas dépasser la récompense plus les frais.

## Commencer

**[Télécharger le portefeuille](https://github.com/bdlxs/bdlxs/releases/latest)** pour Windows ou Linux : il contient
déjà un nœud, et peut ouvrir votre propre pool.

En anglais : [débuter](docs/GETTING-STARTED.md) et [ouvrir une pool](docs/RUN-A-POOL.md).

Sans rien télécharger : le **[portefeuille en ligne](https://bdl-pool.com/wallet)** marche dans le navigateur et y garde
vos clés. Une page web est moins sûre qu'un programme installé : pour de petites sommes seulement.

## BDL pool

[bdl-pool.com](https://bdl-pool.com) est la pool que je fais tourner. Elle mine BXL et d'autres monnaies SHA-256 : BTC, BCH,
BSV, FB, DGB, XEC, BCH2 et PPC. Choisissez un pseudo sur le site, enregistrez vos adresses une fois, et elle peut envoyer
votre mineur sur la monnaie qui rapporte le plus. Le bloc paie directement votre adresse. SOLO, PPLNS ou PROP, 2 % de frais.

| | |
|---|---|
| Serveur | `mine.bdl-pool.com:22045` |
| Utilisateur | `pseudo.machine` |
| Mot de passe | `x` |

## Documents

[Installer un nœud](docs/INSTALLER-UN-NOEUD.md) · [Miner à la maison](docs/HOME_MINING.md) ·
[Règles exactes](docs/CONSENSUS_SPEC.md) · [Difficulté](docs/DIFFICULTY_ALGORITHM.md) ·
[Résistance à la centralisation](docs/ASIC_RESISTANCE.md) · [Menaces](docs/THREAT_MODEL.md) ·
[Sécurité](docs/SECURITY_ANALYSIS.md) · [Mesures](docs/BENCHMARKS.md) ·
[Réseaux de test](docs/TESTNET_PLAN.md) · [Activation](docs/ACTIVATION.md) ·
[Dossier de relecture](docs/RELECTURE.md) · [Feuille de route](docs/ROADMAP.md) · [Versions](CHANGELOG.fr.md) ·
[Signaler un défaut](SECURITY.md)

## Règles de la monnaie

**Tous les nœuds, pools et portefeuilles doivent être en 1.5.3 ou plus récent avant le bloc 10 300**, où la difficulté
minimale SHA-256d descend à 100 000. Une version plus ancienne se retrouverait sur une autre chaîne. **Les processeurs
peuvent miner aussi dès le bloc 10 100**, avec RandomX : il faut déjà la 1.5.1.

| | |
|---|---|
| Temps de bloc visé | 60 secondes ; plus long à la difficulté minimale |
| Récompense | 50 BXL, puis 25 BXL dès le bloc 10 000 ; divisée par deux tous les 2 102 400 blocs |
| Difficulté minimale SHA-256d sur le réseau principal | 10 millions des blocs 10 000 à 10 299, puis 100 000 |
| Récompense utilisable après | 100 blocs |
| Bloc définitif | après 2 h, et 6 blocs au-dessus dès le bloc 10 000 |
| Difficulté (ASERT) | demi-vie 1 h, secours après 20 min |

- **PoW** : sha256d sur l'en-tête de 80 octets, comme Bitcoin ; RandomX en plus dès le bloc 10 100.
- **Difficulté dès le bloc 2100** : ASERT, avec un secours quand aucun bloc ne vient ; voir les [règles exactes](docs/CONSENSUS_SPEC.md).
- **Blocs définitifs** : un bloc définitif ne peut plus être effacé par une chaîne publiée tard.
- **Difficulté jusqu'au bloc 2099** : LWMA-1 réajustée à chaque bloc, fenêtre de 60 blocs, temps de résolution
  plafonné à 6 × 60 s. Difficulté de départ 13 970 (~1 TH/s pour un bloc par minute) pendant
  les 60 premiers blocs ; limite basse : difficulté 1 (`0x1d00ffff`).
- **Version des blocs** : les 3 bits de tête valent `001` (`version & 0xE0000000 ==
  0x20000000`) ; les bits 13 à 28 sont libres pour le version rolling (le BM1370 mine à
  pleine vitesse). Aucun déploiement versionbits.
- **Récompense** : 25 BXL dès le bloc 10 000, divisée par deux tous les 2 102 400 blocs, 8 décimales. Offre totale ≈ 105,37 millions de BXL. Aucun pré-minage ; la sortie du genesis
  est un `OP_RETURN`, impossible à dépenser.
- **Soft forks** : BIP34, BIP65, BIP66, BIP68/112/113 et segwit v0 actifs dès le genesis.
- **Horodatage dès le bloc 2100** : après le bloc précédent, au plus 2 minutes dans le futur. Avant : après
  la médiane des 11 derniers blocs, au plus 10 minutes dans le futur.
- **Adresses** : bech32 `bxl1q…` (P2WPKH, par défaut) ; base58 `N…` (P2PKH) et `W…` (P2SH)
  acceptées.

### Genesis

| | |
|---|---|
| Message | `Euronews 22/12/2026 L'Europe durcit le ton face à la Chine, mais est-elle prête à en payer le prix ?` |
| Heure (Unix) | 1797938362 |
| Nonce | 2161818382 |
| Racine de Merkle | `0fd032f1886ecde96b8445b13c091f4dc1a1dab9a24440c285abd165aba6f858` |
| Hash | `00000000bc5af3eaeb3645bd8112dfcd58c3b6ef57817a5adf18a9829cdd267e` |

Reproductible : `monnaie --mine-genesis --main --time 1797938362 --message "<message>"`.

### Réseau principal

| | |
|---|---|
| Magic | `b3 7a e1 5d` |
| Port P2P | 39735 |
| Port RPC (127.0.0.1 seulement) | 39736 |
| Port Stratum | 39737 |

Le programme en ligne de commande parle anglais. Pour le français : `BDLXS_LANG=fr` devant la commande.

## Compiler

RandomX demande CMake et un compilateur C++.

```sh
cargo build --release
cargo test --release
python3 tests/e2e_regtest.py   # regtest de bout en bout : affiche « TOUT OK »
python3 tests/e2e_p2p.py       # trois nœuds, transaction, réorganisation : « TOUT OK »
```

## Portefeuille

Le fichier est `<datadir>/wallet.json` (par défaut `monnaie-data/wallet.json`), en
permissions 600.

```sh
./target/release/monnaie wallet new        # crée le portefeuille et 100 clés d'avance
./target/release/monnaie wallet address    # nouvelle adresse bxl1q…
./target/release/monnaie wallet balance    # disponible / en maturation (nœud lancé)
./target/release/monnaie wallet send ADRESSE 1.5
```

Les frais sont au minimum du nœud, soit 1 unité (0,00000001 BXL) par vB en temps normal, et
montent seuls si sa file d'attente est pleine. `--fee-rate N` les fixe à N unités par vB. Un envoi
sorti de la file y revient tant qu'il n'est pas confirmé (14 jours au plus) : ne le refaites pas
aussitôt, il pourrait partir deux fois.

**Sauvegardez `wallet.json` juste après `wallet new`** : la copie couvre les 100 premières
adresses et monnaies rendues. Le portefeuille parle au RPC local du nœud ; gardez-les sur la
même machine.

### Mot de passe

```sh
./target/release/monnaie wallet password    # le met, ou le change
```

- Il est demandé à chaque envoi. Le solde, les adresses et le minage n'en ont pas besoin.
- **Oublié, personne ne peut le retrouver : les pièces sont perdues.**
- Refaites une sauvegarde après l'avoir mis ou changé. Celles d'avant contiennent les anciennes clés
  sans protection (ou avec l'ancien mot de passe) : qui en a une peut encore prendre les pièces des
  adresses déjà données. Pour s'en protéger aussi, envoyez ces pièces à une nouvelle adresse et
  minez sur une nouvelle adresse.
- Les clés privées sont chiffrées par XChaCha20-Poly1305, avec une clé tirée du mot de passe par
  Argon2id (256 Mio). Un programme espion présent au moment où il est tapé peut le voler.
- Les clés publiques et les adresses restent lisibles, et une modification du fichier n'est vue qu'au
  prochain mot de passe tapé. Qui peut déjà écrire dans ce dossier pourrait donc y glisser son
  adresse : avant de recevoir une grosse somme, tapez votre mot de passe une fois (petit envoi).
- Effacer un ancien `wallet.json` ne garantit pas qu'il disparaisse du disque.
- Une version du programme d'avant le mot de passe ne sait pas lire ce fichier, et n'y touche pas.

### 24 mots

```sh
./target/release/monnaie wallet words      # crée les 24 mots, ou les remontre
./target/release/monnaie wallet move       # déplace les anciennes pièces sous leur protection
./target/release/monnaie wallet restore    # refait un portefeuille depuis 24 mots
```

- Il faut d'abord un mot de passe. Écrivez les mots sur papier, dans l'ordre : **qui les a peut prendre vos
  pièces**, et ils suffisent à les retrouver sans aucun fichier, même si le mot de passe est oublié.
- Dans un portefeuille déjà utilisé, ils ne couvrent que les adresses créées ensuite. `wallet move` déplace
  les pièces des anciennes ; donnez la nouvelle adresse à vos mineurs. **Gardez quand même une sauvegarde du
  fichier** : un paiement peut encore arriver sur une ancienne adresse.
- `restore` demande un nœud à jour, relié à d'autres, et n'écrase jamais un portefeuille. Il cherche 5 000
  adresses après la dernière qui a encore des pièces ; `wallet search` va jusqu'à 50 000. Il ne retrouve pas la
  liste des envois passés, et peut redonner comme neuve une adresse déjà donnée mais vide.
- En ligne de commande, les mots sont effacés de l'écran après Entrée, mais pas après Ctrl+C : fermez alors
  le terminal.
- Normes de Bitcoin : BIP39 (liste anglaise, sans mot supplémentaire), BIP32 et BIP84, chemin
  `m/84'/4347980'/0'/0/n`. Le numéro 4347980 (« BXL ») n'est pas inscrit à SLIP-0044.
  La restauration cherche aussi la monnaie rendue par d'autres portefeuilles dans `m/84'/4347980'/0'/1/n`.
- Une version du programme d'avant les 24 mots ne sait pas lire ce fichier, et n'y touche pas.

### Portefeuille graphique

Le dossier `gui/` contient une fenêtre pour voir le solde, recevoir (avec code QR), envoyer et
sauvegarder. Elle est écrite en Rust avec egui ; sa présentation et ses
icônes viennent de Bitcoin Core (licences dans `gui/assets`), sans son code.

```sh
cd gui && cargo build --release
./target/release/bdlxs-wallet --datadir DOSSIER    # dossier de wallet.json, ~/.bdlxs par défaut
```

- Si aucun nœud ne tourne sur la machine, elle lance le sien, relié au réseau. `--node` l'y oblige ; `--rpc IP:PORT`
  désigne un nœud précis, et n'en lance alors jamais.
- L'onglet « Miner » ouvre une pool solo sur le port 39737, avec le nœud de la fenêtre seulement.
- Anglais ou français, au choix dans « Réglages ».
- Elle utilise le même `wallet.json` que la ligne de commande. Son journal des envois est dans
  `wallet-gui.json`, à côté.
- Les deux peuvent servir en même temps : si l'autre a modifié le portefeuille entre-temps, rien n'est
  écrasé et l'opération est à recommencer.
- Un envoi prend au plus 1 470 pièces environ (récompenses de minage, par exemple). Au-delà, le
  programme donne le montant possible en une fois.
- Les frais sont montrés avant l'envoi, et rien ne part sans confirmation.
- Un mot de passe peut protéger `wallet.json` et ses sauvegardes (voir ci-dessus).
- Copie automatique : un autre ordinateur peut copier `wallet.json` régulièrement, puis écrire dans le même
  dossier un fichier `copie-ailleurs` avec le double SHA-256 de sa copie (hexadécimal, à l'envers comme un txid). La fenêtre compte alors
  la sauvegarde comme faite.
- Le nœud ne garde pas l'historique : la fenêtre montre les pièces présentes et les envois faits
  depuis elle, pas les anciens mouvements.

## Lancer le nœud

```sh
./target/release/monnaie --node --stratum IP_DU_PC:39737
```

Le nœud mine seul tant que ni pair (`--peer IP:PORT`) ni écoute (`--listen IP:PORT`) n'est
donné. Le RPC n'écoute que sur 127.0.0.1. Options : `--datadir`, `--min-diff N` (256 par défaut, plancher du BM1370),
`--testnet` pour le réseau de test, `--regtest` pour des essais sur une seule machine.

Le port Stratum peut être redirigé sur la box pour accueillir des mineurs d'Internet : ils se partagent 192 places et
ont les mêmes limites que par un relais. Tout est expliqué dans [RUN-A-POOL.md](docs/RUN-A-POOL.md) (en anglais).

## Rejoindre le réseau

```sh
./target/release/monnaie --node --peer node.bdl-pool.com:29650 --trusted-block HAUTEUR:EMPREINTE
```

`--trusted-block`, conseillé au premier démarrage, est un bloc récent donné par quelqu'un de confiance : un nœud
neuf ne peut alors pas être trompé par une fausse chaîne.

Le nœud télécharge et vérifie tous les en-têtes et tous les blocs, puis suit la chaîne de plus
grand travail cumulé qui contient ses blocs définitifs. `--peer` peut être répété ; les adresses apprises des autres nœuds sont
gardées dans `<datadir>/peers.dat`, les adresses IP bannies (24 h) dans `banned.dat`. Ajoutez
`--stratum IP_DU_PC:39737` pour miner : le travail n'est distribué que lorsque le nœud est sur
la meilleure chaîne connue. Attendez la fin de la synchronisation avant de brancher un mineur.

Avec `--peer`, le nœud attend la réponse d'un premier pair avant de distribuer du travail : sans
limite s'il est neuf (il commencerait sinon une chaîne à part), 10 minutes au plus s'il a déjà
des blocs. Sans `--peer`, l'attente est d'une minute au plus si `peers.dat` contient des adresses.
Ensuite, perdre ses pairs n'arrête pas le minage.

**Gardez l'horloge à l'heure (NTP)** : un bloc daté de plus de 2 minutes dans le futur est
refusé, et le nœud n'ajuste jamais son heure d'après le réseau.

## Ouvrir son nœud

```sh
./target/release/monnaie --node --listen 0.0.0.0:39735 --peer node.bdl-pool.com:29650
```

Pour être joignable depuis Internet, redirigez sur la box **le seul port TCP 39735** vers le PC
et autorisez-le dans le pare-feu. **Jamais 39736 (RPC).** Un nœud ouvert
montre son adresse IP publique aux autres nœuds. Limites : 32 pairs entrants
(`--max-inbound N`), 4 par adresse IP (par /64 en IPv6), 8 sortants.

### Sans montrer son adresse

```sh
./target/release/monnaie --node --only-peers --relay-listen 127.0.0.1:39745
```

Un relais (petit serveur loué, service de tunnel) reçoit les visiteurs et les transmet à ce port. Le nœud les
traite tous comme des inconnus, et `--only-peers`, obligatoire ici, l'empêche d'appeler des adresses apprises, ce qui montrerait la
sienne. Le relais, lui, connaît votre adresse. Ne donnez pas ce port à un autre programme, et n'envoyez pas le
relais vers le port de `--listen` : ses visiteurs passeraient pour des machines de la maison. Ne donnez pas non plus
à ce nœud l'adresse de son propre relais avec `--peer`.

### Pool solo publique et explorateur

```sh
./target/release/monnaie --node --stratum IP_DU_PC:39737 --stratum-relay 127.0.0.1:39747
./target/release/monnaie web 127.0.0.1:39750 pool.exemple:PORT
```

`--stratum-relay` ouvre une seconde porte de minage, réservée aux mineurs amenés par un relais : 192 au plus,
comptés à part de ceux de la maison, coupés s'ils envoient trop de messages ou de fausses parts. Elle refuse
toute adresse autre que celle de la machine elle-même. Chaque mineur reçoit la récompense entière de ses blocs,
directement à son adresse : la pool ne garde l'argent de personne. Stratum V1 n'est pas chiffré.

`monnaie web` affiche l'état du réseau, les mineurs et les blocs. C'est un programme à part, en lecture seule,
sans accès au portefeuille ; à placer derrière un tunnel Cloudflare. Un autre serveur HTTPS sur la même machine
doit effacer l'en-tête `CF-Connecting-IP` reçu des visiteurs, qui sert à limiter chacun. Les mêmes chiffres en JSON :
`/api/v1/status`, `/api/v1/blocks[/HAUTEUR]`, `/api/v1/block/HAUTEUR_OU_EMPREINTE`, `/api/v1/miner/ADRESSE`.

## Suivre le nœud (RPC)

```sh
curl -s http://127.0.0.1:39736 -d '{"id":1,"method":"getpeerinfo","params":[]}'
```

- `getblockchaininfo`, `getblockcount`, `getbestblockhash` : état de la chaîne
- `getconnectioncount`, `getpeerinfo` : pairs connectés (`addr`, `inbound`)
- `getmempoolinfo` : transactions en attente
- `generate [N, ADRESSE]` : mine N blocs sur le CPU, en `--regtest` seulement

### Notifications de blocs ZeroMQ

Ajoutez `--zmqpubhashblock tcp://127.0.0.1:28332` pour publier les changements de pointe de la chaîne
active. Indiquez une adresse IPv4 ou une adresse IPv6 entre crochets, et un port non nul.
Abonnez-vous à `hashblock`. Chaque message a trois trames : le sujet, le hash de 32 octets
dans l'ordre d'affichage, puis un numéro de séquence de 4 octets en petit-boutiste à partir de zéro.
Un abonné lent peut perdre des messages. Le RPC `getzmqnotifications` renvoie l'adresse et la limite
de la file (1 000 par abonné). Il renvoie `[]` quand la publication est désactivée (par défaut).

Écoutez sur `127.0.0.1` ou sur un réseau privé, car la connexion n'a ni mot de passe ni chiffrement.

## Régler le Bitaxe (AxeOS)

- URL : `IP_DU_PC`, port `39737` (Stratum TCP, sans TLS)
- Utilisateur : `<votre adresse bxl1q…>.bitaxe` — la récompense de chaque bloc va à cette
  adresse
- Mot de passe : `x` (ignoré)
- Monnaie : « BDLXS (BXL) » ou « Auto »

## Licence

[MIT](LICENSE). Les exemples de `tests/data` viennent de Bitcoin Core et de Bitcoin Cash Node, aussi sous licence MIT.
