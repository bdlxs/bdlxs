# Miner BDLXS à la maison

BDLXS utilise SHA-256d, comme Bitcoin. Les petits mineurs domestiques marchent sans modification. Les
grosses machines industrielles aussi : **BDLXS n'est pas réservée aux petits mineurs**, et une machine
industrielle qui viendrait prendrait presque tous les blocs.

## Il faut

- un nœud à jour sur le réseau de la maison ([INSTALLER-UN-NOEUD.md](INSTALLER-UN-NOEUD.md)) ;
- une adresse `bxl1q…` de son portefeuille ;
- un mineur SHA-256d.

Lancer le nœud avec le serveur de minage, en remplaçant par l'adresse locale de la machine :

```sh
./target/release/monnaie --node --stratum 192.168.1.10:39737
```

Ne jamais ouvrir le port 39737 sur la box.

## Réglages du mineur

| Réglage | Valeur |
|---|---|
| Adresse (Stratum URL) | l'adresse locale du nœud, sans `stratum+tcp://` |
| Port | 39737 |
| Utilisateur | `ADRESSE.nom`, par exemple `bxl1q….bitaxe` |
| Mot de passe | `x` (ignoré) |

La récompense entière va à l'adresse du mineur qui trouve le bloc. Il n'y a ni compte ni paiement à
attendre. Elle se dépense après 100 blocs.

## À quoi s'attendre

La part de blocs est la part de puissance. Un bloc arrive toutes les 60 s environ, soit 1 440 par jour.

| Ma puissance | Seul avec 1,2 TH/s en face | Face à 100 Bitaxe (120 TH/s) |
|---|---:|---:|
| 1,2 TH/s (Bitaxe Gamma) | 720 blocs par jour | 14 par jour |
| 500 GH/s | 424 par jour | 6 par jour |
| 1 MH/s (ESP32, chiffre haut) | 1 tous les 2 ans et 3 mois | 1 tous les 228 ans |

**Ces chiffres valent jusqu'au bloc 9 999.** Du bloc 10 000 au bloc 10 299, la difficulté est d'au moins 10 millions :
un Bitaxe de 1,2 TH/s trouve en moyenne environ 2 blocs par jour au minimum de difficulté. Dès le bloc 10 300,
le minimum SHA-256d passe à environ 100 000 sur le réseau principal.

Un ESP32 (NerdMiner) mine vraiment, mais ne trouvera sans doute jamais rien seul. Il lui faudrait un
pool avec partage, qui n'existe pas encore. Il doit aussi pouvoir envoyer des parts plus faciles que le plancher
de 256 : `--min-diff 0.001`, au lancement du nœud.

## Appareils essayés

| Appareil | Résultat |
|---|---|
| Bitaxe Gamma (BM1370) | Mine le réseau principal depuis le 22/12/2026, version rolling comprise |
| NerdQaxe, NerdMiner, BDLMiner | **Pas encore essayés** |

## En cas de souci

- **Aucune part** : vérifier que l'utilisateur finit par `.nom` et que l'adresse commence par `bxl1q`.
- **Parts refusées `stale`** : quelques-unes sont normales, au moment où un bloc arrive.
- **Rien ne démarre** : le nœud ne donne pas de travail tant qu'il n'est pas à jour.
- **Changer de monnaie** : si vous êtes seul à miner, la chaîne s'arrête jusqu'au retour.
- **Changer d'adresse** : les blocs déjà trouvés restent à l'ancienne, à garder dans le portefeuille.
