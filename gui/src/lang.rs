//! Français ou anglais. Le code écrit ses textes en français ; `tr` les traduit au moment de les
//! afficher, y compris les messages venus du nœud et du portefeuille.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set_english(on: bool) {
    ENGLISH.store(on, Ordering::Relaxed);
}

pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

/// La langue de l'ordinateur est-elle autre que le français ?
pub fn system_is_english() -> bool {
    !sys_locale::get_locale().is_some_and(|l| l.to_lowercase().starts_with("fr"))
}

/// Le texte dans la langue choisie ; tel quel si la table ne le connaît pas.
pub fn tr(text: impl AsRef<str>) -> String {
    match english() {
        true => to_english(text.as_ref()),
        false => text.as_ref().to_string(),
    }
}

static EXACT: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    TABLE
        .iter()
        .filter(|(f, _)| !f.contains("{}"))
        .copied()
        .collect()
});
static PATTERNS: LazyLock<Vec<(Vec<&str>, &str)>> = LazyLock::new(|| {
    let with_holes = TABLE.iter().filter(|(f, _)| f.contains("{}"));
    with_holes
        .map(|(f, e)| (f.split("{}").collect(), *e))
        .collect()
});

fn to_english(text: &str) -> String {
    if let Some(e) = EXACT.get(text) {
        return e.to_string();
    }
    for (parts, english) in PATTERNS.iter() {
        if let Some(holes) = holes(text, parts) {
            let mut holes = holes.into_iter().map(to_english);
            let mut out = String::new();
            for (i, part) in english.split("{}").enumerate() {
                if i > 0 {
                    out += &holes.next().unwrap_or_default();
                }
                out += part;
            }
            return out;
        }
    }
    text.to_string()
}

/// Ce que `text` met à la place de chaque `{}`.
fn holes<'a>(text: &'a str, parts: &[&str]) -> Option<Vec<&'a str>> {
    let (first, rest) = parts.split_first()?;
    let (last, middle) = rest.split_last()?;
    let mut text = text.strip_prefix(first)?.strip_suffix(last)?;
    let mut out = Vec::new();
    for part in middle {
        let (hole, after) = text.split_once(part)?;
        out.push(hole);
        text = after;
    }
    out.push(text);
    Some(out)
}

/// Français, anglais. `{}` : un morceau repris, traduit à son tour, dans le même ordre des deux
/// côtés. Le premier modèle qui convient gagne : les plus vagues sont à la fin.
const TABLE: &[(&str, &str)] = &[
    // Onglets, menus et barre d'état.
    ("Vue d'ensemble", "Overview"),
    ("Le solde et les derniers mouvements", "Balance and recent activity"),
    ("Envoyer", "Send"),
    ("Envoyer des BXL à une adresse", "Send BXL to an address"),
    ("Recevoir", "Receive"),
    ("Vos adresses, à donner pour être payé", "Your addresses, to give out and get paid"),
    ("La liste des transactions", "Your transaction list"),
    ("Miner", "Mining"),
    ("Votre pool : branchez vos mineurs sur cet ordinateur", "Your pool: point your miners at this computer"),
    ("Portefeuille illisible", "Wallet cannot be read"),
    ("Rien n'a été modifié.", "Nothing was changed."),
    ("Fichier", "File"),
    ("Nouveau portefeuille", "New wallet"),
    ("Restaurer avec 24 mots…", "Restore from 24 words…"),
    ("Sauvegarder le portefeuille…", "Back up wallet…"),
    ("Quitter", "Quit"),
    ("Réglages", "Settings"),
    ("Changer le mot de passe…", "Change password…"),
    ("Chiffrer le portefeuille…", "Encrypt wallet…"),
    ("Mes 24 mots…", "My 24 words…"),
    ("Masquer les montants", "Hide amounts"),
    ("Aide", "Help"),
    ("À propos du portefeuille BDLXS", "About the BDLXS wallet"),
    ("Nœud injoignable", "Node unreachable"),
    ("Démarrage du nœud…", "Starting node…"),
    ("Nœud arrêté", "Node stopped"),
    ("Connexion au réseau BDLXS…", "Connecting to the BDLXS network…"),
    ("Synchronisation en cours", "Synchronizing"),
    ("Aucun autre nœud connecté", "No other node connected"),
    ("À jour", "Up to date"),
    ("Encore quelques secondes.", "A few more seconds."),
    ("Le solde affiché peut être ancien.", "The balance shown may be out of date."),
    ("Bloc {}", "Block {}"),
    ("Portefeuille à jour", "Wallet up to date"),
    ("{} connexion au réseau BDLXS", "{} connection to the BDLXS network"),
    ("{} connexions au réseau BDLXS", "{} connections to the BDLXS network"),
    ("Ce portefeuille a ses 24 mots", "This wallet has its 24 words"),
    ("Ce portefeuille n'a pas encore de 24 mots", "This wallet has no 24 words yet"),
    ("Protégé par un mot de passe", "Protected by a password"),
    ("Sans mot de passe", "No password"),
    ("Réseau de test : pièces sans valeur", "Test network: worthless coins"),
    ("Masquer ce message", "Hide this message"),
    ("Portefeuille BDLXS", "BDLXS Wallet"),
    ("Portefeuille BDLXS (réseau de test)", "BDLXS Wallet (test network)"),
    ("Fermer", "Close"),
    ("Annuler", "Cancel"),
    ("Copier", "Copy"),
    // Alertes.
    ("Pas de mot de passe : qui copie ce portefeuille peut le vider.", "No password: anyone who copies this wallet can empty it."),
    ("Mettre un mot de passe", "Set a password"),
    ("Pas encore de 24 mots : notés sur papier, ils permettent de retrouver ses pièces sans fichier.", "No 24 words yet: written on paper, they let you recover your coins without any file."),
    ("Créer mes 24 mots", "Create my 24 words"),
    ("{} sont sur d'anciennes adresses, que vos 24 mots ne couvrent pas. Donnez votre nouvelle adresse à vos mineurs. Le reste pourra être déplacé plus tard : envoi en attente, ou minage de moins de 100 blocs.", "{} are on old addresses that your 24 words do not cover. Give your miners your new address. The rest can be moved later: pending payment, or mined less than 100 blocks ago."),
    ("{} sont sur d'anciennes adresses, que vos 24 mots ne couvrent pas. Donnez votre nouvelle adresse à vos mineurs.", "{} are on old addresses that your 24 words do not cover. Give your miners your new address."),
    ("Les déplacer", "Move them"),
    ("Portefeuille modifié : la copie automatique l'enregistre dans quelques minutes.", "Wallet changed: the automatic copy will save it within a few minutes."),
    ("Sauvegarde à faire : sans elle, une panne de disque ferait perdre vos pièces.", "Backup needed: without one, a disk failure would lose your coins."),
    ("Sauvegarder maintenant", "Back up now"),
    // Mot de passe.
    ("Changer le mot de passe", "Change password"),
    ("Protéger le portefeuille", "Protect the wallet"),
    ("Il sera demandé à chaque envoi. Voir le solde, recevoir et miner restent libres.", "It will be asked for every payment. Seeing the balance, receiving and mining stay open."),
    ("Mot de passe actuel", "Current password"),
    ("Nouveau mot de passe", "New password"),
    ("Le même, encore une fois", "The same one again"),
    ("Quatre ou cinq mots sans rapport entre eux font un bon mot de passe.", "Four or five unrelated words make a good password."),
    ("Oublié, personne ne peut le retrouver : vos pièces seraient perdues. Notez-le sur papier, à l'abri.", "If you forget it, nobody can recover it and your coins are lost. Write it on paper and keep it safe."),
    ("J'ai compris et je l'ai noté", "I understand and I wrote it down"),
    ("Au moins {} caractères.", "At least {} characters."),
    ("Les deux mots de passe sont différents.", "The two passwords are different."),
    ("Enregistrer le mot de passe", "Save password"),
    ("Mot de passe", "Password"),
    // Premier lancement et 24 mots.
    ("Bienvenue", "Welcome"),
    ("Il n'y a pas encore de portefeuille dans ce dossier :", "There is no wallet in this folder yet:"),
    ("Si vous en avez déjà un, fermez cette fenêtre et ouvrez-la sur son dossier.", "If you already have one, close this window and open it on that folder."),
    ("Créer un portefeuille", "Create a wallet"),
    ("Retrouver le mien avec 24 mots", "Recover mine from 24 words"),
    ("Vos 24 mots", "Your 24 words"),
    ("Mettez d'abord un mot de passe : il protège aussi les 24 mots.", "Set a password first: it protects the 24 words too."),
    ("Écrits sur papier, ils permettent de retrouver vos pièces sans cet ordinateur ni aucun fichier.", "Written on paper, they let you recover your coins without this computer or any file."),
    ("Ils ne couvrent que les nouvelles adresses. Pour les anciennes, gardez aussi une sauvegarde du fichier.", "They only cover new addresses. For the old ones, keep a backup of the file as well."),
    ("Personne ne doit les voir : ils donnent accès à tout.", "Nobody must see them: they give access to everything."),
    ("Voir mes 24 mots", "Show my 24 words"),
    ("Chercher plus loin", "Search further"),
    ("S'il manque des pièces après avoir tapé vos 24 mots", "If coins are missing after typing your 24 words"),
    ("Sur votre feuille, retrouvez ces trois mots.", "Find these three words on your sheet."),
    ("Mot n° {}", "Word no. {}"),
    ("Vérifier et enregistrer", "Check and save"),
    ("Revoir les mots", "See the words again"),
    ("Écrivez-les sur papier, dans l'ordre et avec leur numéro.", "Write them on paper, in order and with their numbers."),
    ("Ni photo, ni fichier, ni message.", "No photo, no file, no message."),
    ("Je les ai écrits", "I wrote them down"),
    ("Retrouver un portefeuille", "Recover a wallet"),
    ("Tapez vos 24 mots dans l'ordre, séparés par des espaces.", "Type your 24 words in order, separated by spaces."),
    ("Ces 24 mots sont valables.", "These 24 words are valid."),
    ("Choisissez un mot de passe pour cet ordinateur.", "Choose a password for this computer."),
    ("Retrouver mes pièces", "Recover my coins"),
    // Vue d'ensemble.
    ("Le nœud n'est pas à jour ou ne répond pas : ces montants peuvent être anciens.", "The node is not up to date or not answering: these amounts may be old."),
    ("Soldes", "Balances"),
    ("Disponible :", "Available:"),
    ("Ce que vous pouvez dépenser maintenant", "What you can spend now"),
    ("En attente :", "Pending:"),
    ("Ce qui vous revient de vos envois, au prochain bloc", "Change from your payments, back in the next block"),
    ("Immature :", "Immature:"),
    ("Récompenses de minage : elles se dépensent après {} blocs", "Mining rewards: they can be spent after {} blocks"),
    ("Total :", "Total:"),
    ("Tout ce que contient ce portefeuille", "Everything this wallet holds"),
    ("Transactions récentes", "Recent transactions"),
    ("Aucune transaction pour l'instant.", "No transactions yet."),
    // Envoi.
    ("Entrez une adresse BDLXS (par exemple {}1q…)", "Enter a BDLXS address (for example {}1q…)"),
    ("Payer à :", "Pay to:"),
    ("Coller l'adresse", "Paste address"),
    ("Effacer l'adresse", "Clear address"),
    ("Montant :", "Amount:"),
    ("0,00000000", "0.00000000"),
    ("Frais de transaction :", "Transaction fee:"),
    ("Recommandés", "Recommended"),
    ("Personnalisés :", "Custom:"),
    ("unités par vB", "units per vB"),
    ("Envoyer…", "Send…"),
    ("Tout effacer", "Clear all"),
    ("Solde :", "Balance:"),
    ("Vous verrez les frais avant de confirmer. Rien ne part avant.", "You will see the fee before confirming. Nothing is sent until then."),
    ("Indiquez l'adresse du destinataire.", "Enter the recipient's address."),
    ("Cette adresse n'est pas une adresse BDLXS valable.", "This is not a valid BDLXS address."),
    ("Montant à corriger, par exemple 1,5 (au plus 8 décimales).", "Check the amount. Use a point for decimals, for example 1.5 (8 at most)."),
    ("Frais : un nombre entier à partir de 1, ou rien.", "Fee: a whole number from 1, or nothing."),
    ("Confirmer l'envoi", "Confirm payment"),
    ("Destinataire : votre propre adresse, les pièces restent à vous", "Recipient: your own address, the coins stay yours"),
    ("Destinataire", "Recipient"),
    ("Montant", "Amount"),
    ("Frais", "Fee"),
    ("Total", "Total"),
    ("Un envoi ne peut pas être annulé. Vérifiez bien l'adresse.", "A payment cannot be undone. Check the address carefully."),
    ("Envoyer maintenant", "Send now"),
    // Réception.
    ("Donnez une adresse à la personne qui vous paie, ou à votre mineur. Une nouvelle par personne reste plus discret.", "Give an address to the person paying you, or to your miner. A new one for each person is more private."),
    ("Plus d'adresse d'avance : la suivante demande le mot de passe.", "No spare addresses left: the next one needs the password."),
    ("Créer une nouvelle adresse de réception", "Create a new receiving address"),
    ("Vos adresses", "Your addresses"),
    ("Montrer aussi les adresses vides", "Show empty addresses too"),
    ("Montrer aussi les adresses vides ({})", "Show empty addresses too ({})"),
    ("Montrer", "Show"),
    ("Copier l'adresse", "Copy address"),
    ("Toutes vont dans ce portefeuille. Les anciennes marchent toujours.", "They all lead to this wallet. Old ones still work."),
    ("Adresse", "Address"),
    ("24 mots", "24 words"),
    ("Contient (BXL)", "Holds (BXL)"),
    ("couverte", "covered"),
    ("hors des 24 mots", "not in the 24 words"),
    ("Votre adresse de réception", "Your receiving address"),
    ("Vos 24 mots ne couvrent pas cette adresse : prenez-en plutôt une nouvelle.", "Your 24 words do not cover this address: use a new one instead."),
    // Transactions.
    ("Toutes les dates", "All dates"),
    ("Aujourd'hui", "Today"),
    ("Ce mois-ci", "This month"),
    ("Cette année", "This year"),
    ("Tous les types", "All types"),
    ("Reçu", "Received"),
    ("Envoyé", "Sent"),
    ("Miné", "Mined"),
    ("Chercher une adresse ou un identifiant", "Search for an address or transaction ID"),
    ("Montant minimum", "Minimum amount"),
    ("Détails…", "Details…"),
    ("Copier l'identifiant", "Copy ID"),
    ("Les pièces reçues puis dépensées ne sont plus dans cette liste.", "Coins received and then spent are no longer listed."),
    ("Montant (BXL)", "Amount (BXL)"),
    ("Aucune transaction à montrer.", "No transactions to show."),
    ("Copier le montant", "Copy amount"),
    ("Copier l'identifiant de la transaction", "Copy transaction ID"),
    ("Détails de la transaction", "Transaction details"),
    ("Renvoyer", "Resend"),
    ("Le donner de nouveau au nœud, s'il tarde à être confirmé", "Hand it to the node again if it is slow to confirm"),
    ("État :", "Status:"),
    ("Date :", "Date:"),
    ("pas encore connue", "not known yet"),
    ("Type :", "Type:"),
    ("Adresse :", "Address:"),
    ("Frais :", "Fee:"),
    ("Identifiant :", "ID:"),
    ("Ses pièces sont dépensées, sans doute par cet envoi, mais rien ne le prouve d'ici. Demandez au destinataire avant de le refaire.", "Its coins are spent, probably by this payment, but nothing here proves it. Ask the recipient before sending again."),
    ("Reçu avec", "Received with"),
    ("Paiement à vous-même", "Payment to yourself"),
    ("Envoyé à", "Sent to"),
    ("En attente du prochain bloc", "Waiting for the next block"),
    ("Confirmé", "Confirmed"),
    ("À vérifier", "To check"),
    ("Confirmé ({})", "Confirmed ({})"),
    ("Immature ({} sur {})", "Immature ({} of {})"),
    // Pool.
    ("Votre pool solo", "Your solo pool"),
    ("Branchez vos mineurs sur cet ordinateur au lieu d'une pool sur Internet. La récompense entière va à l'adresse du mineur qui trouve le bloc.", "Point your miners at this computer instead of a pool on the Internet. The whole reward goes to the address of the miner that finds the block."),
    ("Démarrer ma pool", "Start my pool"),
    ("La démarrer à chaque ouverture du portefeuille", "Start it whenever the wallet opens"),
    ("Attendez que le nœud soit à jour.", "Wait until the node is up to date."),
    ("Pool en marche. Elle s'arrête quand vous fermez cette fenêtre.", "Pool running. It stops when you close this window."),
    ("Ce portefeuille utilise un nœud lancé à part : sa pool se règle avec ce nœud, pas ici.", "This wallet uses a node started separately: its pool is set up with that node, not here."),
    ("À régler dans le mineur", "Miner settings"),
    ("Serveur :", "Server:"),
    ("Port :", "Port:"),
    ("Utilisateur :", "Username:"),
    ("Mot de passe :", "Password:"),
    ("créez d'abord une adresse dans « Recevoir »", "create an address in “Receive” first"),
    ("adresse de cet ordinateur introuvable", "address of this computer not found"),
    ("« bitaxe » est un nom au choix, pour reconnaître la machine.", "“bitaxe” can be any name that identifies the machine."),
    ("Mineurs connectés : {}", "Miners connected: {}"),
    ("Blocs trouvés depuis l'ouverture : {}", "Blocks found since opening: {}"),
    ("Ouvrir à d'autres sur Internet", "Open it to others on the Internet"),
    ("Dans votre box, redirigez le port TCP {} vers cet ordinateur, puis donnez votre adresse Internet. Votre adresse IP sera visible, et l'ordinateur doit rester allumé.", "In your router, forward TCP port {} to this computer, then share your Internet address. Your IP address will be visible, and the computer has to stay on."),
    ("Guide : pool avec un site, ou sans montrer son adresse", "Guide: pool with a website, or without showing your address"),
    ("le nœud n'est pas encore prêt", "the node is not ready yet"),
    ("serveur stratum {} : {}", "mining port {}: {}"),
    // À propos et sauvegarde.
    ("Portefeuille BDLXS {}", "BDLXS Wallet {}"),
    ("Logiciel libre, licence MIT, fourni sans garantie. Présentation et icônes reprises de Bitcoin Core (The Bitcoin Core developers ; icônes Typicons de Stephen Hutchings).", "Free software, MIT licence, no warranty. Layout and icons taken from Bitcoin Core (The Bitcoin Core developers; Typicons icons by Stephen Hutchings)."),
    ("Sauvegarder le portefeuille", "Back up the wallet"),
    ("Copiez-le sur une clé USB, gardée ailleurs que près de l'ordinateur.", "Copy it to a USB stick and keep that away from the computer."),
    ("Sur le même disque que le portefeuille, une panne détruirait les deux.", "On the same disk as the wallet, one failure would destroy both."),
    ("Le même mot de passe la protège : sans lui, elle ne sert à rien.", "The same password protects it: without the password it is useless."),
    ("Ce fichier n'est pas protégé par un mot de passe : qui l'a peut prendre vos pièces.", "This file has no password: anyone who has it can take your coins."),
    ("Copie automatique sur un autre ordinateur : dernière le {}.", "Automatic copy to another computer: last on {}."),
    ("Fichier à créer", "File to create"),
    ("Enregistrer la copie", "Save copy"),
    // Résultats des commandes.
    ("Ces 24 mots n'ont PAS été enregistrés : si vous les avez écrits, jetez la feuille.", "These 24 words were NOT saved: if you wrote them down, throw the sheet away."),
    ("Portefeuille créé. Faites tout de suite une sauvegarde.", "Wallet created. Make a backup right away."),
    ("Nouvelle adresse créée.", "New address created."),
    ("Portefeuille créé, mais aucune pièce n'a été trouvée avec ces mots. Si vous en attendiez, essayez « Réglages », « Mes 24 mots », puis « Chercher plus loin ».", "Wallet created, but no coins were found with these words. If you expected some, try “Settings”, “My 24 words”, then “Search further”."),
    ("Portefeuille retrouvé. Vos pièces s'affichent dans un instant.", "Wallet recovered. Your coins will appear in a moment."),
    ("le nœud n'est pas à jour : attendez la fin de la synchronisation", "the node is not up to date: wait until it has synchronized"),
    ("Aucune autre pièce trouvée.", "No other coins found."),
    ("{} pièce(s) retrouvée(s).", "{} coin(s) recovered."),
    ("Ce ne sont pas les bons mots. Relisez votre feuille.", "Those are not the right words. Check your sheet."),
    ("PAS enregistrés ({}). Réessayez ; sinon, jetez la feuille.", "NOT saved ({}). Try again; otherwise throw the sheet away."),
    ("Vos 24 mots sont enregistrés. Une adresse vous attend dans « Recevoir ».", "Your 24 words are saved. An address is ready for you in “Receive”."),
    ("Vos 24 mots sont enregistrés. Ils ne couvrent pas les adresses déjà données : prenez la nouvelle, dans « Recevoir », pour vos mineurs et vos prochains paiements.", "Your 24 words are saved. They do not cover addresses already given out: use the new one, in “Receive”, for your miners and future payments."),
    ("Mot de passe enregistré. Faites tout de suite une nouvelle sauvegarde. Les anciennes ne sont pas protégées : envoyez-vous vos pièces à une nouvelle adresse, et minez dessus.", "Password saved. Make a new backup right away. Older ones are not protected: send your coins to a new address of yours, and mine to it."),
    ("Le nouveau mot de passe est enregistré, l'ancien ne marche plus. Faites tout de suite une nouvelle sauvegarde : les précédentes gardent l'ancien.", "The new password is saved and the old one no longer works. Make a new backup right away: earlier ones keep the old password."),
    ("{} ; des pièces sont prises par un envoi en attente de confirmation", "{}; some coins are held by a payment waiting for confirmation"),
    ("aucun envoi préparé", "no payment prepared"),
    ("Mot de passe incorrect (ou fichier du portefeuille modifié).", "Wrong password (or the wallet file was altered)."),
    ("Envoi transmis au réseau. Il sera confirmé dans un prochain bloc.", "Payment sent to the network. It will be confirmed in an upcoming block."),
    ("réponse du nœud perdue, l'envoi est peut-être parti : ne le refaites pas, suivez-le dans Transactions ({})", "the node's answer was lost and the payment may have gone out: do not send it again, follow it in Transactions ({})"),
    ("envoi inconnu", "unknown payment"),
    ("envoi illisible dans le journal", "payment cannot be read from the log"),
    ("Le nœud n'a pas repris cet envoi. Il est peut-être déjà confirmé : attendez le prochain bloc avant d'en refaire un ({})", "The node did not take this payment. It may already be confirmed: wait for the next block before sending again ({})"),
    ("Le nœud a bien cet envoi. Il sera confirmé dans un prochain bloc.", "The node has this payment. It will be confirmed in an upcoming block."),
    ("portefeuille illisible : {}", "wallet cannot be read: {}"),
    ("{} existe déjà : choisissez un autre nom", "{} already exists: choose another name"),
    ("Sauvegarde faite et vérifiée : {}. Elle est sur le même disque que le portefeuille : copiez-la sur une clé USB.", "Backup made and checked: {}. It is on the same disk as the wallet: copy it to a USB stick."),
    ("Sauvegarde faite et vérifiée : {}", "Backup made and checked: {}"),
    ("autre version ou autre réseau", "another version or another network"),
    ("journal des envois illisible", "payment log cannot be read"),
    ("Le portefeuille s'est arrêté sur une erreur imprévue. Fermez cette fenêtre et rouvrez-la ; avant de refaire un envoi, regardez dans Transactions.", "The wallet stopped on an unexpected error. Close this window and open it again; before repeating a payment, look in Transactions."),
    ("le nœud s'est arrêté à cause d'une erreur : fermez puis rouvrez le portefeuille", "the node stopped because of an error: close the wallet and open it again"),
    ("ce portefeuille est déjà ouvert dans une autre fenêtre", "this wallet is already open in another window"),
    ("fenêtre impossible à ouvrir : {}", "the window could not be opened: {}"),
    ("dossier personnel introuvable : donnez --datadir", "home folder not found: use --datadir"),
    ("{} attend une valeur\n{}", "{} needs a value\n{}"),
    ("usage : bdlxs-wallet [--datadir DOSSIER] [--rpc IP:PORT] [--node] [--testnet|--regtest]", "usage: bdlxs-wallet [--datadir FOLDER] [--rpc IP:PORT] [--node] [--testnet|--regtest]"),
    // Messages du portefeuille.
    ("transaction refusée", "transaction rejected"),
    ("un autre programme a modifié le portefeuille entre-temps : rien n'a été enregistré, recommencez", "another program changed the wallet meanwhile: nothing was saved, try again"),
    ("le nœud suit un autre réseau", "the node follows another network"),
    ("le nœud n'a pas fini de rattraper la chaîne, ou n'est relié à aucun autre : attendez, puis recommencez", "the node is still catching up with the chain, or has no connection: wait, then try again"),
    ("portefeuille occupé par un autre programme : réessayez", "wallet in use by another program: try again"),
    ("{} existe déjà : portefeuille conservé", "{} already exists: wallet kept"),
    ("clé privée invalide", "invalid private key"),
    ("version de portefeuille inconnue", "unknown wallet version"),
    ("portefeuille du réseau {}, pas {}", "wallet for network {}, not {}"),
    ("liste de clés absente", "missing key list"),
    ("clé publique illisible", "public key cannot be read"),
    ("nombre de clés invalide", "invalid number of keys"),
    ("protection illisible", "protection cannot be read"),
    ("clé illisible", "key cannot be read"),
    ("clés du portefeuille incohérentes", "inconsistent wallet keys"),
    ("clés du portefeuille incohérentes avec les 24 mots", "wallet keys do not match the 24 words"),
    ("ce portefeuille a déjà ses 24 mots", "this wallet already has its 24 words"),
    ("mettez d'abord un mot de passe : il protège aussi les 24 mots", "set a password first: it protects the 24 words too"),
    ("portefeuille verrouillé : mot de passe attendu", "wallet locked: password needed"),
    ("portefeuille verrouillé", "wallet locked"),
    ("portefeuille verrouillé : mot de passe actuel attendu", "wallet locked: current password needed"),
    ("vérification échouée : portefeuille inchangé", "check failed: wallet unchanged"),
    ("réserve d'adresses vide : créez une nouvelle adresse avec le mot de passe", "no spare addresses left: create a new address with the password"),
    ("24 mots absents", "24 words missing"),
    ("réponse listunspent invalide", "invalid listunspent answer"),
    ("réponse du nœud : montant invalide", "node answer: invalid amount"),
    ("réponse du nœud : txid invalide", "node answer: invalid txid"),
    ("vout invalide", "invalid vout"),
    ("frais trop bas : le nœud demande au moins {} unité(s) par vB en ce moment", "fee too low: the node currently asks for at least {} unit(s) per vB"),
    ("frais très élevés en ce moment : au moins {} unités par vB. Attendez, ou choisissez-les avec --fee-rate N", "fees are very high right now: at least {} units per vB. Wait, or choose “Custom”"),
    ("montant trop petit : au moins {}", "amount too small: at least {}"),
    ("trop de petites pièces pour un seul envoi : au plus {} en une fois. Faites plusieurs envois", "too many small coins for one payment: {} at most at once. Make several payments"),
    ("fonds insuffisants : {} disponible(s) pour {} plus les frais ; {} en maturation (récompenses de moins de {} confirmations)", "not enough funds: {} available for {} plus the fee; {} maturing (rewards with fewer than {} confirmations)"),
    ("fonds insuffisants : {} disponible(s) pour {} plus les frais", "not enough funds: {} available for {} plus the fee"),
    ("ce portefeuille n'a pas encore de 24 mots", "this wallet has no 24 words yet"),
    ("prochaine adresse hors des 24 mots : rien n'a été préparé", "next address not in the 24 words: nothing was prepared"),
    ("aucune pièce à déplacer pour l'instant (celles du minage attendent 100 blocs)", "no coins to move right now (mined ones wait 100 blocks)"),
    ("réponse inattendue du nœud : {}", "unexpected answer from the node: {}"),
    ("mot de passe incorrect (ou fichier du portefeuille modifié)", "wrong password (or the wallet file was altered)"),
    ("mot de passe trop court : au moins {} caractères", "password too short: at least {} characters"),
    ("chiffrement impossible", "encryption failed"),
    ("{} mots attendus, {} reçus", "{} words expected, {} given"),
    ("le mot n° {} n'est pas dans la liste", "word no. {} is not in the list"),
    ("ces mots ne vont pas ensemble : l'un est faux, ou l'ordre est mauvais", "these words do not fit together: one is wrong, or the order is"),
    // Messages du nœud.
    ("{} : dossier de données d'un autre réseau ({}, attendu {})", "{}: data folder of another network ({}, expected {})"),
    ("en-têtes incohérents avec l'UTXO (pointes différentes)", "headers do not match the UTXO set (different tips)"),
    ("en-têtes incohérents avec l'UTXO (hauteur {})", "headers do not match the UTXO set (height {})"),
    ("ce nœud est sur le réseau {}, pas {}", "this node is on network {}, not {}"),
    ("rien n'a été envoyé : {}", "nothing was sent: {}"),
    ("hasard du système : {}", "system randomness: {}"),
    ("mot de passe : {}", "password: {}"),
    ("nœud : {}", "node: {}"),
    ("réseau : {}", "network: {}"),
    ("bloc {} : {}", "block {}: {}"),
    // Les plus vagues.
    ("{} illisible : {}", "{} cannot be read: {}"),
    ("{} mots sur {}", "{} of {} words"),
    ("{} : {}", "{}: {}"),
    ("{} ; {}", "{}; {}"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_and_nested_messages() {
        assert_eq!(
            to_english("Au moins 8 caractères."),
            "At least 8 characters."
        );
        let nested = "rien n'a été envoyé : /home/a/wallet.json illisible : disque plein";
        assert_eq!(
            to_english(nested),
            "nothing was sent: /home/a/wallet.json cannot be read: disque plein"
        );
        assert_eq!(
            to_english("Immature (3 confirmations sur 100)"),
            "Immature (3 confirmations of 100)"
        );
        for (f, e) in TABLE {
            assert_eq!(f.matches("{}").count(), e.matches("{}").count(), "{f}");
        }
    }

    /// Tout texte français écrit dans la fenêtre a sa traduction.
    #[test]
    fn nothing_is_left_in_french() {
        const INTERNAL: &[&str] = &[
            "une adresse tient dans un code QR",
            "icône {name}",
            "icône intégrée",
            // Dans le terminal seulement, montrés tels quels, ou identiques en anglais.
            "nœud : {why}",
            "réglages : {e}",
            "(mot de passe)",
            "(24 mots)",
            "mot de passe",
            "Français",
            "{}.{frac} BXL",
            "{out},{frac} BXL",
            " BXL",
            "{:>2}. {word}",
            "actions adresses",
            "actions transactions",
            "a propos",
            "Copyright © 2026 The BDLXS developers",
            "{n} confirmation",
            "{n} confirmations",
            "{} {amount} {}",
        ];
        let mut missing = Vec::new();
        for source in [
            include_str!("app.rs"),
            include_str!("engine.rs"),
            include_str!("look.rs"),
            include_str!("main.rs"),
            include_str!("own_node.rs"),
        ] {
            let code = source.split("#[cfg(test)]\nmod tests").next().unwrap();
            let code = code
                .split("#[cfg(test)]\npub(crate) mod tests")
                .next()
                .unwrap();
            for text in literals(code) {
                let french = text.chars().any(|c| "éèêàçœÉÀ«".contains(c)) || text.contains(' ');
                let french = french && !text.starts_with('%') && text != " ";
                let filled = fill(&text);
                if french && !INTERNAL.contains(&text.as_str()) && to_english(&filled) == filled {
                    missing.push(text);
                }
            }
        }
        assert!(missing.is_empty(), "sans traduction : {missing:#?}");
    }

    fn literals(code: &str) -> Vec<String> {
        let (mut out, mut chars) = (Vec::new(), code.lines());
        let mut code = String::new();
        for line in chars.by_ref().filter(|l| !l.trim_start().starts_with("//")) {
            code += line;
            code.push('\n');
        }
        let mut c = code.chars().peekable();
        while let Some(x) = c.next() {
            if x == '\'' && c.peek() == Some(&'"') {
                c.next(); // le caractère '"'
            }
            if x != '"' {
                continue;
            }
            let mut text = String::new();
            while let Some(x) = c.next() {
                match x {
                    '"' => break,
                    '\\' => match c.next() {
                        Some('\n') => while c.next_if(|x| x.is_whitespace()).is_some() {},
                        Some('n') => text.push('\n'),
                        Some(x) => text.push(x),
                        None => {}
                    },
                    x => text.push(x),
                }
            }
            out.push(text);
        }
        out
    }

    /// `{…}` remplacé par une valeur.
    fn fill(text: &str) -> String {
        let mut out = String::new();
        let mut parts = text.split('{');
        out += parts.next().unwrap();
        for p in parts {
            out.push('7');
            out += p.split_once('}').map_or(p, |(_, after)| after);
        }
        out
    }
}
