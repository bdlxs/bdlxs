# Installer un nœud BDLXS (BXL)

Un nœud télécharge la chaîne BDLXS, vérifie chaque bloc et aide le réseau à tenir. Il en faut un
pour avoir un portefeuille ou pour miner chez soi.

**Le plus simple** : le portefeuille en fenêtre, pour Windows ou Linux, contient déjà un nœud. Prenez-le sur la
[page de la dernière version](https://github.com/bdlxs/bdlxs/releases/latest) et ouvrez-le ; l'onglet « Miner » y
ouvre aussi votre propre pool. Une pool pour tout le monde : [RUN-A-POOL.md](RUN-A-POOL.md) (en anglais).

La suite est pour un nœud **sans fenêtre, sous Linux** (Debian ou Ubuntu), compilé soi-même : un PC allumé, environ
2 Go d'espace libre et une vingtaine de minutes.

BDLXS est une monnaie toute jeune et expérimentale : elle n'a pas de cours, et rien ne garantit
qu'elle en ait un un jour. Le créateur a miné seul jusqu'à l'ouverture du réseau.

## 1. Préparer le PC

Dans un terminal :

```sh
sudo apt update
sudo apt install -y build-essential curl git
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
. "$HOME/.cargo/env"
```

## 2. Télécharger et compiler

```sh
git clone https://github.com/bdlxs/bdlxs.git
cd bdlxs
cargo build --release
```

La compilation est finie quand la ligne `Finished` s'affiche.

## 3. Lancer le nœud

`node.bdl-pool.com:29650` est le nœud public de départ :

```sh
./target/release/monnaie --node --peer node.bdl-pool.com:29650
```

Mieux, au premier lancement : ajoutez un bloc récent, donné par quelqu'un de confiance (hauteur, deux
points, empreinte). Votre nœud ne pourra pas être trompé par une fausse chaîne :

```sh
./target/release/monnaie --node --peer node.bdl-pool.com:29650 --trusted-block HAUTEUR:EMPREINTE
```

Pour en donner un à votre tour : `./target/release/monnaie chain list`, lignes `final_height` et `final`.

Si le nœud écrit « deux chaînes se contredisent », ne minez pas et n'acceptez aucun paiement avant d'avoir
demandé laquelle est la bonne.

Des lignes `nouvelle pointe : hauteur …` défilent : le nœud rattrape la chaîne. Laissez ce terminal
ouvert. **Ctrl+C** arrête le nœud ; la même commande le relance là où il en était.

## 4. Vérifier

Dans un deuxième terminal :

```sh
curl -s http://127.0.0.1:39736 -d '{"id":1,"method":"getblockcount","params":[]}'
curl -s http://127.0.0.1:39736 -d '{"id":1,"method":"getbestblockhash","params":[]}'
```

`result` donne la hauteur, puis l'empreinte du dernier bloc. À la même hauteur, tout le monde doit
avoir la même empreinte.

## 5. Créer un portefeuille

Nœud lancé, dans le deuxième terminal :

```sh
cd bdlxs
./target/release/monnaie wallet new
./target/release/monnaie wallet address
./target/release/monnaie wallet balance
```

L'adresse commence par `bxl1q` : c'est elle que vous donnez pour recevoir des BXL.

**Copiez tout de suite le fichier `monnaie-data/wallet.json` sur une clé USB.** Il contient vos
clés : si vous le perdez, vos BXL sont perdus ; si quelqu'un d'autre l'obtient, il peut les
dépenser. Ne l'envoyez à personne et ne le mettez jamais en ligne.

Pour envoyer 1,5 BXL :

```sh
./target/release/monnaie wallet send ADRESSE 1.5
```

## 6. Miner (facultatif)

Attendez que le nœud ait rattrapé la chaîne, puis arrêtez-le et relancez-le avec l'adresse locale de
votre PC (`hostname -I` l'affiche, par exemple `192.168.1.50`) :

```sh
./target/release/monnaie --node --peer node.bdl-pool.com:29650 --stratum 192.168.1.50:39737
```

Sur le mineur (un Bitaxe, par exemple) :

- URL : `192.168.1.50`, port `39737`
- Utilisateur : votre adresse `bxl1q…`, suivie de `.bitaxe`
- Mot de passe : `x`

Sans nœud à vous, vous pouvez miner sur la pool solo publique : les réglages sont sur
[bdl-pool.com](https://bdl-pool.com) (`mine.bdl-pool.com`, port `36757`).

La récompense d'un bloc est utilisable 100 blocs plus tard, soit environ 1 h 40 à un bloc par
minute, et plus longtemps à la difficulté minimale. Passez en version 1.4.0 ou plus récente avant le bloc 10 000, et 1.5.0 avant le bloc 11 000.

## Sécurité

- N'ouvrez **jamais** le port 39736 sur votre box. Le 39737 est la pool : ouvrez-le seulement pour accueillir des
  mineurs d'Internet.
- Votre adresse IP est visible des nœuds auxquels vous vous connectez.
- Gardez l'horloge du PC à l'heure automatique : un bloc trop en avance est refusé.
- Pour rendre votre nœud joignable depuis Internet, lisez « Ouvrir son nœud » dans le
  [README](../README.fr.md).

## En cas de problème

| Message | Que faire |
|---|---|
| `Connection refused` pour le nœud | Le nœud d'en face est arrêté ou l'adresse est fausse. Le vôtre réessaie tout seul. |
| `en attente d'un premier pair avant de miner` | Normal : le nœud attend de joindre le réseau. |
| `node.bdl-pool.com` introuvable | Certains filtres DNS bloquent ce nom : essayez `13.143.243.147:29650`. |
| Le portefeuille ne répond pas | Le nœud doit tourner sur le même PC, dans un autre terminal. |
