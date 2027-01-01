# Déploiement prudent d’un pool BXL

Ce profil pour Linux isole un nouveau nœud sans portefeuille. Il ne modifie aucune règle de validité, de rémunération ou de finalité. Il ne protège pas contre une majorité de travail hostile. La pose du profil reste une opération de l’administrateur du serveur.

## Avant toute bascule

1. Tester sur une machine de préproduction. Conserver le binaire, les unités, les configurations et une sauvegarde cohérente des données existantes. Ne jamais faire tourner deux nœuds sur le même répertoire. Ne pas copier de portefeuille sur le serveur de minage.
2. Préparer un compte système dédié `bxl-node`, sans connexion interactive. Compiler cette révision avec Rust stable, CMake et un compilateur C++ via `cargo build --locked --release`. Installer le binaire sous `/usr/local/bin/monnaie` en lecture et exécution seules pour le service. Conserver les fichiers du service sous contrôle de root.
3. Examiner `bxl-node.service`. Le profil démarre un nouveau répertoire sous `/var/lib/bxl-node`. Ajouter plusieurs `--peer HÔTE:PORT` indépendants déjà validés. Contrôler leur diversité géographique, d’hébergement et d’administration. Le point d’amorçage fourni ne suffit pas à en garantir l’indépendance.
4. Si le pool souhaite se déclarer, ajouter par exemple `BDL_POOL_ID=nord-2` dans `/etc/bxl/pool.env`. Choisir son propre nom permanent. Ne jamais y placer une phrase de récupération, une clé, un identifiant personnel ou un secret. Sans variable, les blocs restent non attribués. La marque est publique et peut être copiée.
5. Pour installer le service, copier son unité dans `/etc/systemd/system`, valider via `systemd-analyze verify /etc/systemd/system/bxl-node.service`, exécuter `systemctl daemon-reload` puis `systemctl start bxl-node`. Vérifier les journaux, les pairs, la synchronisation et la concordance des blocs avec des nœuds indépendants avant de rediriger le moindre mineur.

## Exposition minimale

| Port TCP | Fonction | Accès |
|---|---|---|
| 39736 | RPC | Boucle locale uniquement |
| 39737 | SHA-256d privé | Boucle locale uniquement |
| 39738 | RandomX | Boucle locale derrière TLS |
| 39739 | Relais SHA-256d | Boucle locale derrière TLS |
| 39747 | Entrée publique SHA-256d | TLS |
| 39748 | Entrée publique RandomX | TLS |

- Exécuter `python3 deploy/check-local.py` dans l’espace réseau du service. Le contrôle porte sur les quatre ports internes du profil. Vérifier également les redirections NAT, les règles IPv4/IPv6, les groupes de sécurité et les publications de ports des conteneurs. Interdire les entrées par défaut. Autoriser les ports TLS choisis, l’administration depuis le VPN et les réponses aux connexions établies. Aucun port P2P entrant n’est requis par ce profil.
- Le modèle HAProxy 3 suppose un serveur dédié. Intégrer ses sections à la configuration existante après vérification. Placer chaîne complète et clé privée TLS dans `/etc/haproxy/bxl.pem` à accès restreint. Prévoir le renouvellement, le rechargement et une alerte d’expiration. Valider avec `haproxy -c -f /etc/haproxy/haproxy.cfg`. Tester le certificat depuis un mineur avec vérification du nom DNS et de la chaîne. Un matériel incompatible TLS doit passer par un tunnel de confiance.
- Adapter les plafonds de sessions et de connexions aux groupes derrière NAT. Ces limites n’empêchent pas la saturation du lien. Pour un endpoint public, prévoir un filtrage TCP anti-DDoS en amont et une solution de repli sur un opérateur indépendant.
- Le modèle SSH suppose un compte administrateur non root capable d’élever ses privilèges, une clé déjà validée, un accès console de secours et un serveur dédié. Examiner les règles existantes, en particulier une éventuelle MFA. Conserver cette MFA. Tester avec `sshd -t`, puis contrôler la configuration effective avec `sshd -T`. Maintenir la session initiale et vérifier une deuxième connexion avant de fermer la première. Le transfert local vers le RPC est réservé aux administrateurs de confiance. Retirer cette possibilité si elle est inutile.

## Vérification et retour arrière

Comparer hauteurs, empreintes et bloc finalisé, tester les deux portes avec une petite partie du parc avant extension. En cas de divergence, suspendre les paiements automatiques et conserver les journaux. Ne jamais automatiser une commande de choix de branche. Rétablir l’ancienne destination des mineurs et les unités antérieures si nécessaire. Vérifier les données du nœud avant de réutiliser un ancien binaire. Ne jamais supprimer la base ni les clés pour résoudre une panne.

Conserver les fonds sur une machine différente, portefeuille chiffré, sauvegardes hors ligne et restauration testée en environnement isolé. Pour toute nouvelle mise en service publique, faire relire la modification et l’exploitation par un tiers indépendant.
