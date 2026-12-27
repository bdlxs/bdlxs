# Pool solo de bdl-pool.com

Le sélecteur indique le serveur à saisir dans le mineur. Les statistiques de la page principale concernent BXL. Chaque bloc paie directement au pool la récompense divisée par 50, arrondie vers le bas en unités atomiques. Le solde va au mineur. Les commissions sont versées dans la monnaie du bloc. Aucune conversion automatique vers BDLSwap.

## BXL

Définir BDL_POOL_FEE_ADDRESS dans l'environnement du nœud Stratum avec une adresse publique du réseau utilisé pour activer les 2 %. Une adresse incorrecte empêche le démarrage. Sans cette variable les frais restent à zéro. Le serveur web lit le taux via getpoolstats.

## BTC

Le serveur Stratum V1 expérimental écoute sur 127.0.0.1. Utiliser Python 3.11+ et un Bitcoin Core synchronisé. Tester avec une instance indépendante en regtest. Isoler les droits RPC du service et limiter les connexions au niveau du relais.

```sh
python3 pool/bitcoin_solo.py --chain regtest --rpc 18443 --cookie "$DATADIR/regtest/.cookie" --fee-address "$BTC_REGTEST_ADDRESS" --port 3334
```

Configurer le mineur local avec stratum+tcp://127.0.0.1:3334, ADRESSE_BTC.nom et le mot de passe x. La difficulté des parts est fixe (--difficulty, 256 par défaut) et plafonnée par la difficulté du bloc.

## Publication

Stratum V1 écoute sur 127.0.0.1. Le nœud de chaque chaîne doit avoir fini la synchronisation. Un serveur par ligne, et un port public distinct par serveur. Publier uniquement après contrôle du relais et des deux paiements par chaîne. Le sélecteur est piloté par les variables BDL_<CODE>_STRATUM au format hôte:port dans le service web. Retirer la variable quand le relais ferme.

| Code | Option | Adresse du mineur |
| --- | --- | --- |
| BTC | --coin BTC | Bitcoin |
| BTC_NMC | --coin BTC --nmc-rpc PORT --nmc-cookie CHEMIN --nmc-fee-address ADRESSE | BTC+NMC |
| BCH | --coin BCH | Adresse bitcoincash: avec préfixe |
| XEC | --coin XEC, Bitcoin ABC avec -simplegbt=1 | Adresse ecash: avec préfixe |
| DGB | --coin DGB, digibyted avec -algo=sha256d | DigiByte |
| PPC | --coin PPC, coinbase version 3 | Peercoin |

Le suffixe .nom est facultatif. Pour BTC_NMC le mineur fournit ses deux adresses dans cet ordre, séparées par un signe +, et l’exploitant configure deux destinations de commission. La preuve AuxPoW peut être acceptée par Namecoin même quand le bloc BTC échoue au seuil Bitcoin. Chaque récompense est payée dans sa propre monnaie. eCash applique les sorties imposées par le modèle du nœud avant le partage du revenu disponible. La validation regtest eCash utilise une difficulté de test sans RTT et ne reproduit pas toutes les obligations du réseau principal.

Le nœud Litecoin Cash doit être lancé en SHA-256d. La version 0.16.4 s’arrête au chargement du bloc initial en regtest sur notre poste. Le serveur LCC bloque le réseau principal jusqu’à validation de cette étape.

## Vérifications locales

```sh
cargo build --locked --bin monnaie
MONNAIE_BIN=target/debug/monnaie python3 tests/e2e_pool.py
MONNAIE_BIN=target/debug/monnaie python3 tests/e2e_pool.py --fee
python3 pool/test_bitcoin_solo.py
```

Le test BTC utilise un portefeuille temporaire, trois transactions en attente, une soumission Stratum et un contrôle des deux sorties sur la chaîne.

Le test multi-chaînes prend un dossier de binaires contenant bch/bitcoind, xec/bitcoind, dgb/digibyted, ppc/peercoind et nmc/namecoind. bitcoind Bitcoin doit être dans le PATH. Les démons communiquent en boucle locale dans des répertoires temporaires :

    python3 pool/test_multi.py /chemin/vers/coins-v1

Les essais couvrent les paiements directs, le cas BTC + NMC et un bloc Namecoin seul. Aucune adresse de production n’est nécessaire.

## BDLXS en regtest

Le [guide multi-algorithme](../experiments/multipow/README.md) décrit le test Stratum BTC + NMC + BDLXS et le mineur CPU RandomX. Sur BTC regtest, utiliser --bdlxs-regtest avec le chemin du binaire bdlxs-multipow et --bdlxs-fee-address avec une adresse regtest. Le paramètre --bdlxs-journal permet de conserver la chaîne locale.
