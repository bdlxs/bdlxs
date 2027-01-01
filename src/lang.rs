//! Anglais par défaut, ou français. Le code écrit ses textes en français ; `tr` les traduit au moment de les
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

/// Le texte dans la langue choisie ; tel quel si la table ne le connaît pas.
pub fn tr(text: impl AsRef<str>) -> String {
    match english() {
        true => to_english(text.as_ref(), 0),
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

/// Un pair ou un visiteur peut avoir écrit une partie du texte : longueur et profondeur bornées.
const MAX_LINE: usize = 4096;
const MAX_DEPTH: u32 = 8;

fn to_english(text: &str, depth: u32) -> String {
    if text.contains('\n') {
        let lines: Vec<_> = text.split('\n').map(|l| to_english(l, depth)).collect();
        return lines.join("\n");
    }
    if text.len() > MAX_LINE || depth > MAX_DEPTH {
        return text.to_string();
    }
    if let Some(e) = EXACT.get(text) {
        return e.to_string();
    }
    for (parts, english) in PATTERNS.iter() {
        if let Some(holes) = holes(text, parts) {
            let mut holes = holes.into_iter().map(|h| to_english(h, depth + 1));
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
    ("{} sont sur d'anciennes adresses, que vos 24 mots ne couvrent pas. Donnez votre nouvelle adresse à vos mineurs. Le reste pourra être déplacé plus tard : envoi en attente, ou minage trop récent.", "{} are on old addresses that your 24 words do not cover. Give your miners your new address. The rest can be moved later: pending payment, or mined too recently."),
    ("{} sont sur d'anciennes adresses, que vos 24 mots ne couvrent pas. Donnez votre nouvelle adresse à vos mineurs.", "{} are on old addresses that your 24 words do not cover. Give your miners your new address."),
    ("{} viennent d'un autre portefeuille qui a les mêmes 24 mots. Le reste pourra être déplacé plus tard : envoi en attente, ou minage trop récent.", "{} come from another wallet that has the same 24 words. The rest can be moved later: pending payment, or mined too recently."),
    ("{} viennent d'un autre portefeuille qui a les mêmes 24 mots.", "{} come from another wallet that has the same 24 words."),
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
    ("usage : bdlxs-wallet [--datadir DOSSIER] [--rpc IP:PORT] [--node] [--testnet|--regtest]", "usage: bdlxs-wallet [--datadir FOLDER] [--rpc IP:PORT] [--node] [--testnet|--regtest]"),
    // Messages du portefeuille.
    ("transaction refusée", "transaction rejected"),
    ("un autre programme a modifié le portefeuille entre-temps : rien n'a été enregistré, recommencez", "another program changed the wallet meanwhile: nothing was saved, try again"),
    ("le nœud suit un autre réseau", "the node follows another network"),
    ("le nœud n'a pas fini de rattraper la chaîne, ou n'est relié à aucun autre : attendez, puis recommencez", "the node is still catching up with the chain, or has no connection: wait, then try again"),
    ("portefeuille occupé par un autre programme : réessayez", "wallet in use by another program: try again"),
    ("{} existe déjà : portefeuille conservé", "{} already exists: wallet kept"),
    ("identifiant de pool invalide", "invalid pool identifier"),
    ("BDL_POOL_ID : texte non valide", "BDL_POOL_ID: invalid text"),
    ("BDL_POOL_ID : 3 à 24 lettres minuscules ASCII ou chiffres, tirets intérieurs, sauf private", "BDL_POOL_ID: 3 to 24 lowercase ASCII letters or digits, internal hyphens allowed, private is reserved"),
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
    ("frais très élevés en ce moment : au moins {} unités par vB. Attendez, ou choisissez-les avec --fee-rate N", "fees are very high right now: at least {} units per vB. Wait, or set the fee yourself (“Custom” in the window, --fee-rate N on the command line)"),
    ("montant trop petit : au moins {}", "amount too small: at least {}"),
    ("trop de petites pièces pour un seul envoi : au plus {} en une fois. Faites plusieurs envois", "too many small coins for one payment: {} at most at once. Make several payments"),
    ("fonds insuffisants : {} disponible(s) pour {} plus les frais ; {} en maturation (récompenses de minage trop récentes)", "not enough funds: {} available for {} plus the fee; {} maturing (mining rewards still too recent)"),
    ("fonds insuffisants : {} disponible(s) pour {} plus les frais", "not enough funds: {} available for {} plus the fee"),
    ("ce portefeuille n'a pas encore de 24 mots", "this wallet has no 24 words yet"),
    ("prochaine adresse hors des 24 mots : rien n'a été préparé", "next address not in the 24 words: nothing was prepared"),
    ("aucune pièce à déplacer pour l'instant (celles du minage sont trop récentes)", "no coins to move right now (mined ones are too recent)"),
    ("réponse inattendue du nœud : {}", "unexpected answer from the node: {}"),
    ("mot de passe incorrect (ou fichier du portefeuille modifié)", "wrong password (or the wallet file was altered)"),
    ("mot de passe trop court : au moins {} caractères", "password too short: at least {} characters"),
    ("chiffrement impossible", "encryption failed"),
    ("{} mots attendus, {} reçus", "{} words expected, {} given"),
    ("le mot n° {} n'est pas dans la liste", "word no. {} is not in the list"),
    ("ces mots ne vont pas ensemble : l'un est faux, ou l'ordre est mauvais", "these words do not fit together: one is wrong, or the order is"),
    // Ligne de commande.
    ("portefeuille : {}", "wallet: {}"),
    ("chaîne : {}", "chain: {}"),
    ("page de la pool sur http://{}", "pool website on http://{}"),
    ("{} : {} (attendu IP:PORT, par exemple 0.0.0.0:{})", "{}: {} (expected IP:PORT, for example 0.0.0.0:{})"),
    ("--rpc-listen : 127.0.0.1:PORT attendu, ces commandes ne s'ouvrent pas aux autres machines", "--rpc-listen: expected 127.0.0.1:PORT, these commands are never opened to other machines"),
    ("--stratum-relay : 127.0.0.1:PORT attendu, avec --stratum", "--stratum-relay: expected 127.0.0.1:PORT, together with --stratum"),
    ("{} attend une valeur", "{} needs a value"),
    ("{} attend une hauteur de bloc", "{} needs a block height"),
    ("{} attend un nombre de secondes", "{} needs a number of seconds"),
    ("{} attend un horodatage Unix", "{} needs a Unix timestamp"),
    ("{} attend HAUTEUR:HASH", "{} needs HEIGHT:HASH"),
    ("{} attend un nombre", "{} needs a number"),
    ("--mine-genesis demande --time et --message", "--mine-genesis needs --time and --message"),
    ("--asert-height n'existe qu'en --regtest", "--asert-height only exists with --regtest"),
    ("--slow-height n'existe qu'en --regtest", "--slow-height only exists with --regtest"),
    ("--slow-height demande --asert-height, avec une hauteur plus basse", "--slow-height needs --asert-height, set to a lower height"),
    ("--asert-height commence à 1", "--asert-height starts at 1"),
    ("--randomx-height n'existe qu'en --regtest", "--randomx-height only exists with --regtest"),
    ("--randomx-height commence à 3", "--randomx-height starts at 3"),
    ("--randomx-height attend une hauteur de bloc", "--randomx-height needs a block height"),
    ("tour des processeurs fini : attente d'un bloc SHA-256d", "the CPU turn is over: waiting for a SHA-256d block"),
    ("bloc RandomX impossible à vérifier : il faut 256 Mio de mémoire libre", "cannot check a RandomX block: 256 MiB of free memory are needed"),
    ("--cpu-stratum : pas encore de blocs RandomX sur ce réseau", "--cpu-stratum: no RandomX blocks on this network yet"),
    ("minage par processeur (RandomX) à l'écoute sur {}", "CPU mining (RandomX) listening on {}"),
    ("minage par processeur en attente : {}", "CPU mining waiting: {}"),
    ("minage par processeur {} : {}", "CPU mining {}: {}"),
    ("bloc RandomX {} trouvé par {}", "RandomX block {} found by {}"),
    ("bloc RandomX {} refusé : {}", "RandomX block {} refused: {}"),
    ("--max-split n'existe qu'en --regtest", "--max-split only exists with --regtest"),
    ("--fee-rate attend un nombre entier d'unités par vB (1 ou plus)", "--fee-rate needs a whole number of units per vB (1 or more)"),
    ("--zmqpubhashblock : adresse invalide (attendu tcp://IP:PORT, port non nul) : {}", "--zmqpubhashblock: invalid address (expected tcp://IP:PORT, nonzero port): {}"),
    ("ZeroMQ : impossible d'écouter sur tcp://{} : {}", "ZeroMQ: cannot listen on tcp://{}: {}"),
    ("usage : monnaie --node [--testnet | --regtest [--asert-height N [--slow-height N]] [--randomx-height N [--cpu-stratum IP:PORT]] [--max-split SECONDES]] [--datadir DOSSIER] [--rpc-listen 127.0.0.1:PORT] [--stratum IP:PORT --stratum-relay 127.0.0.1:PORT --payout ADRESSE --diff N --min-diff N]", "usage: monnaie --node [--testnet | --regtest [--asert-height N [--slow-height N]] [--randomx-height N [--cpu-stratum IP:PORT]] [--max-split SECONDS]] [--datadir FOLDER] [--rpc-listen 127.0.0.1:PORT] [--stratum IP:PORT --stratum-relay 127.0.0.1:PORT --payout ADDRESS --diff N --min-diff N]"),
    ("               [--listen IP:PORT] [--max-inbound N] [--peer IP:PORT]... [--only-peers] [--relay-listen 127.0.0.1:PORT] [--trusted-block HAUTEUR:HASH] [--zmqpubhashblock tcp://IP:PORT]", "               [--listen IP:PORT] [--max-inbound N] [--peer IP:PORT]... [--only-peers] [--relay-listen 127.0.0.1:PORT] [--trusted-block HEIGHT:HASH] [--zmqpubhashblock tcp://IP:PORT]"),
    ("        monnaie --mine-genesis --main|--testnet|--regtest --time UNIX --message TEXTE", "        monnaie --mine-genesis --main|--testnet|--regtest --time UNIX --message TEXT"),
    ("        monnaie wallet new|address|balance|password|words|move|restore|search|send ADRESSE MONTANT [--fee-rate N] [--testnet|--regtest] [--datadir D] [--rpc IP:PORT]", "        monnaie wallet new|address|balance|password|words|move|restore|search|send ADDRESS AMOUNT [--fee-rate N] [--testnet|--regtest] [--datadir D] [--rpc IP:PORT]"),
    ("        monnaie web IP:PORT [SERVEUR_DE_MINAGE:PORT] [--testnet|--regtest] [--rpc IP:PORT]", "        monnaie web IP:PORT [MINING_SERVER:PORT] [--testnet|--regtest] [--rpc IP:PORT]"),
    ("usage : monnaie wallet new|address|balance|password|words|move|restore|search|send ADRESSE MONTANT [--fee-rate UNITÉS_PAR_VB]", "usage: monnaie wallet new|address|balance|password|words|move|restore|search|send ADDRESS AMOUNT [--fee-rate UNITS_PER_VB]"),
    ("attention : de nouvelles clés ont été ajoutées, vos sauvegardes ne les ont pas. Refaites une sauvegarde de wallet.json", "warning: new keys were added and your backups do not have them. Back up wallet.json again"),
    ("montant invalide : {} (ex. 1.5, au plus 8 décimales)", "invalid amount: {} (e.g. 1.5, at most 8 decimals)"),
    ("aucun portefeuille, lancez wallet new ({})", "no wallet, run wallet new ({})"),
    ("rien n'a été envoyé : un envoi en attente utilise déjà ces pièces. Attendez le prochain bloc, puis recommencez", "nothing was sent: a pending payment already uses these coins. Wait for the next block, then try again"),
    ("réponse du nœud perdue, l'envoi {} est peut-être parti : vérifiez le solde après le prochain bloc avant de recommencer ({})", "the node's answer was lost and payment {} may have gone out: check the balance after the next block before trying again ({})"),
    ("mot de passe à taper dans un terminal : {}", "the password must be typed in a terminal: {}"),
    ("Mot n° {} sur {}", "Word no. {} of {}"),
    ("Pas dans la liste. Mot n° {}, encore une fois", "Not in the list. Word no. {} again"),
    ("Mot de passe du portefeuille", "Wallet password"),
    ("nœud injoignable (--rpc)", "node unreachable (--rpc)"),
    ("portefeuille créé : {}", "wallet created: {}"),
    ("Sauvegardez ce fichier maintenant : il contient les {} prochaines adresses et monnaies rendues.", "Back up this file now: it holds the next {} addresses and change outputs."),
    ("disponible    : {}", "available : {}"),
    ("en maturation : {}", "maturing  : {}"),
    ("dont récent   : {} (pas encore définitif, peut encore être annulé)", "recent    : {} of the available (not final yet, can still be undone)"),
    ("Définitif ({})", "Final ({})"),
    ("Récent ({}) : peut encore être annulé", "Recent ({}): can still be undone"),
    ("dont récent :", "of which recent:"),
    ("Reçu il y a peu, pas encore définitif : une attaque du réseau peut encore l'annuler. Attendez avant de donner quelque chose en échange.", "Received recently, not final yet: an attack on the network can still undo it. Wait before giving anything in return."),
    ("Le mot de passe sera demandé à chaque envoi. Oublié, personne ne peut le retrouver : les pièces seraient perdues.", "The password will be asked for every payment. If you forget it, nobody can recover it and the coins are lost."),
    ("les deux mots de passe sont différents : rien n'a changé", "the two passwords are different: nothing changed"),
    ("les deux mots de passe sont différents : rien n'a été créé", "the two passwords are different: nothing was created"),
    ("les anciennes ne sont pas protégées", "older ones are not protected"),
    ("les anciennes gardent l'ancien mot de passe", "older ones keep the old password"),
    ("mot de passe enregistré", "password saved"),
    ("Refaites une sauvegarde de {} : {}.", "Back up {} again: {}."),
    ("mettez d'abord un mot de passe : monnaie wallet password", "set a password first: monnaie wallet password"),
    ("Entrée pour finir", "Press Enter to finish"),
    ("Écrivez ces 24 mots sur papier, dans l'ordre. Qui les a peut prendre vos pièces : ni photo, ni fichier, ni message.", "Write these 24 words on paper, in order. Anyone who has them can take your coins: no photo, no file, no message."),
    ("Entrée quand c'est écrit", "Press Enter once they are written"),
    ("Vérification, mot n° {}", "Check, word no. {}"),
    ("ce n'est pas le bon mot : rien n'a changé. Ces 24 mots ne servent à rien, jetez-les et recommencez", "that is not the right word: nothing changed. These 24 words are useless, throw them away and start again"),
    ("24 mots enregistrés", "24 words saved"),
    ("Votre nouvelle adresse :", "Your new address:"),
    ("Ils ne couvrent PAS les adresses déjà données. Déplacez vos pièces avec « wallet move », donnez la nouvelle adresse à vos mineurs, et gardez pour toujours une sauvegarde du fichier : un paiement peut encore arriver sur une ancienne adresse.", "They do NOT cover addresses already given out. Move your coins with “wallet move”, give your miners the new address, and always keep a backup of the file: a payment can still arrive at an old address."),
    ("{} déplacé(s) vers {}, frais {}, txid {}", "{} moved to {}, fee {}, txid {}"),
    ("Recommencez après le prochain bloc s'il en reste.", "Run it again after the next block if any are left."),
    ("aucune autre pièce trouvée", "no other coins found"),
    ("{} pièce(s) trouvée(s)", "{} coin(s) found"),
    ("portefeuille refait : {}", "wallet rebuilt: {}"),
    ("AUCUNE PIÈCE TROUVÉE : vérifiez vos mots, ou cherchez plus loin avec « wallet search »", "NO COINS FOUND: check your words, or search further with “wallet search”"),
    ("envoyé, txid {}", "sent, txid {}"),
    ("pas de 24 mots", "no 24 words"),
    ("{} : {} (nœud arrêté, ou autre --datadir ?)", "{}: {} (node stopped, or another --datadir?)"),
    ("clé impossible à calculer", "key cannot be computed"),
    ("trop de clés", "too many keys"),
    // Adresses.
    ("adresse invalide (Base58Check attendu, pas bech32)", "invalid address (expected Base58Check, not bech32)"),
    ("préfixe d'adresse {} inconnu sur ce réseau", "address prefix {} unknown on this network"),
    ("bech32 : casse mélangée", "bech32: mixed case"),
    ("bech32 : adresse trop longue", "bech32: address too long"),
    ("bech32 : séparateur absent", "bech32: missing separator"),
    ("bech32 : préfixe '{}' au lieu de '{}'", "bech32: prefix '{}' instead of '{}'"),
    ("bech32 : adresse trop courte", "bech32: address too short"),
    ("bech32 : caractère invalide", "bech32: invalid character"),
    ("bech32 : somme de contrôle invalide (bech32m / taproot non géré)", "bech32: invalid checksum (bech32m / taproot not supported)"),
    ("bech32 : données vides", "bech32: no data"),
    ("bech32 : version de témoin {} non gérée", "bech32: witness version {} not supported"),
    ("bech32 : bourrage invalide", "bech32: invalid padding"),
    ("bech32 : programme de {} octets non géré (20 ou 32 attendus)", "bech32: {}-byte program not supported (expected 20 or 32)"),
    // Journal du nœud.
    ("nouvelle pointe : hauteur {}", "new tip: height {}"),
    ("nouveau template hauteur {}", "new template, height {}"),
    ("mode solo : ni pair ni écoute configurés, le nœud mine seul", "solo mode: no peer and no listening port, this node mines alone"),
    ("reprise : {} en-têtes, UTXO à la hauteur {}", "resuming: {} headers, UTXO set at height {}"),
    ("reprise : {} en-tête(s) non connecté(s) retiré(s)", "resuming: {} unconnected header(s) removed"),
    ("reprise : en-tête {} reconstruit depuis le bloc", "resuming: header {} rebuilt from its block"),
    ("RPC à l'écoute sur {}", "RPC listening on {}"),
    ("P2P à l'écoute sur {}", "P2P listening on {}"),
    ("relais attendu sur {}", "waiting for a relay on {}"),
    ("stratum SOLO à l'écoute sur {}", "SOLO stratum listening on {}"),
    ("mineurs du relais attendus sur {}", "waiting for relayed miners on {}"),
    ("serveur RPC : {}", "RPC server: {}"),
    ("source de templates indisponible : {}", "no block template available: {}"),
    ("BLOC SOLO trouvé par {} à la hauteur {} : {}", "SOLO BLOCK found by {} at height {}: {}"),
    ("rafraîchissement après bloc impossible : {}", "refresh after a block failed: {}"),
    ("bloc trouvé mais submitblock a échoué : {}", "block found but submitblock failed: {}"),
    ("ATTENTION : choix manuel de chaîne impossible : {}", "WARNING: choosing a chain by hand is not possible: {}"),
    ("ATTENTION : {} blocs remplacés par ceux d'une autre chaîne. Voir `monnaie chain`", "WARNING: {} blocks replaced by those of another chain. See `monnaie chain`"),
    ("ATTENTION : {} illisible, plus aucun bloc n'est définitif", "WARNING: {} cannot be read, no block is final any more"),
    ("ATTENTION : {} : {}, plus aucun bloc n'est définitif", "WARNING: {}: {}, no block is final any more"),
    ("ATTENTION : deux chaînes se contredisent depuis le bloc {}, et ce nœud est trop neuf pour savoir laquelle est la bonne. Ne pas miner ni accepter de paiement avant d'avoir comparé `monnaie chain list` avec un nœud de confiance, puis lancé `monnaie chain choose` avec la bonne chaîne", "WARNING: two chains contradict each other since block {}, and this node is too new to know which one is right. Do not mine or accept payments before comparing `monnaie chain list` with a node you trust, then running `monnaie chain choose` with the right chain"),
    ("ATTENTION : pas de minage avant d'avoir retrouvé le bloc définitif {} (hauteur {}). S'il ne revient pas : `monnaie chain list`, puis `monnaie chain choose` avec la chaîne à garder", "WARNING: no mining until final block {} (height {}) is found again. If it does not come back: `monnaie chain list`, then `monnaie chain choose` with the chain to keep"),
    ("ATTENTION : une autre chaîne (hauteur {}) a plus de travail, mais arrive trop tard : refusée. Attaque, ou réseau coupé en deux trop longtemps. Voir `monnaie chain`", "WARNING: another chain (height {}) has more work but arrives too late: rejected. Either an attack, or the network was split for too long. See `monnaie chain`"),
    ("ATTENTION : la chaîne choisie contient un bloc invalide, choix abandonné", "WARNING: the chosen chain contains an invalid block, choice dropped"),
    ("chaîne choisie en attente : {}", "waiting for the chosen chain: {}"),
    ("ce nœud suit une chaîne qui ne contient pas le bloc de confiance {} : vérifier son empreinte, puis `monnaie chain choose`, ou repartir d'un dossier neuf (garder wallet.json)", "this node follows a chain that does not contain trusted block {}: check its hash, then use `monnaie chain choose`, or start from a new folder (keep wallet.json)"),
    ("ce nœud a déjà des blocs définitifs, et pas encore le bloc {} : relancer sans --trusted-block, qui sert au premier démarrage", "this node already has final blocks, but not block {} yet: restart without --trusted-block, which is for the first start"),
    ("le bloc {} ne suit pas les règles actuelles (activation d'ASERT : {}) : ces données viennent d'autres règles, repartir d'un dossier neuf (garder wallet.json)", "block {} does not follow the current rules (ASERT activation: {}): this data comes from other rules, start from a new folder (keep wallet.json)"),
    ("en-tête {} illisible", "header {} cannot be read"),
    ("headers.dat : retour à la hauteur {} impossible", "headers.dat: cannot go back to height {}"),
    ("headers.dat : pointe de l'UTXO introuvable", "headers.dat: UTXO tip not found"),
    ("headers.dat : fin abîmée retirée après la hauteur {}", "headers.dat: damaged end removed after height {}"),
    ("bloc {} absent : impossible de reconstruire les en-têtes", "block {} missing: headers cannot be rebuilt"),
    ("bloc {} illisible : {}", "block {} cannot be read: {}"),
    ("bloc {} absent", "block {} missing"),
    ("bloc {} à garder : {}", "keeping block {}: {}"),
    ("bloc en attente non gardé : {}", "pending block not kept: {}"),
    ("lecture bloc {} : {}", "reading block {}: {}"),
    ("reprise de la chaîne : {} ; nouvel essai dans {} s", "chain recovery: {}; trying again in {} s"),
    ("reprise de la chaîne : {}", "chain recovery: {}"),
    ("restauration de l'ancienne chaîne : {}", "restoring the old chain: {}"),
    ("retrait du bloc non écrit : {}", "block removal not written: {}"),
    ("stockage du bloc : {}", "storing the block: {}"),
    ("bloc du pair {} daté {} s en avance : mis en attente. Si cela se répète, vérifier l'heure de cette machine", "block from peer {} dated {} s ahead: put on hold. If this keeps happening, check this machine's clock"),
    ("bloc invalide du pair {} : {}", "invalid block from peer {}: {}"),
    ("chaîne choisie pas enregistrée : {}", "chosen chain not saved: {}"),
    ("chaîne choisie pas enregistrée, nouvel essai plus tard : {}", "chosen chain not saved, trying again later: {}"),
    ("choix abandonné, impossible de l'écrire : {}", "choice dropped, it cannot be written: {}"),
    ("pair {} : file d'envoi pleine, coupé", "peer {}: send queue full, cut off"),
    ("pair {} banni : {}", "peer {} banned: {}"),
    ("pair {} : {}", "peer {}: {}"),
    ("visiteur du relais {} coupé : {}", "relay visitor {} cut off: {}"),
    ("entrant {} refusé : {}", "inbound {} refused: {}"),
    ("entrant {} : {}", "inbound {}: {}"),
    ("sortant {} : {}", "outbound {}: {}"),
    ("écoute P2P : {}", "P2P listening: {}"),
    ("trop de visiteurs du relais", "too many relay visitors"),
    ("trop de connexions depuis cette adresse", "too many connections from this address"),
    ("trop de pairs entrants", "too many inbound peers"),
    ("l'écoute du relais doit rester sur cette machine (127.0.0.1)", "the relay port must stay on this machine (127.0.0.1)"),
    ("--relay-listen demande aussi --only-peers", "--relay-listen also needs --only-peers"),
    ("genesis du réseau {} pas encore miné : lancer --mine-genesis et recopier les valeurs", "genesis of network {} not mined yet: run --mine-genesis and copy the values"),
    ("message du genesis trop long (255 octets au plus)", "genesis message too long (255 bytes at most)"),
    ("genesis publié incohérent avec ses paramètres", "published genesis does not match its parameters"),
    // Réponses du nœud.
    ("changement de chaîne interrompu par une erreur de disque", "chain switch interrupted by a disk error"),
    ("en attente d'un premier pair avant de miner", "waiting for a first peer before mining"),
    ("attente du bloc définitif ou de la chaîne choisie (voir `monnaie chain list`)", "waiting for the final block or the chosen chain (see `monnaie chain list`)"),
    ("nœud pas à jour : synchronisation en cours", "node not up to date: synchronizing"),
    ("synchronisation en cours (UTXO à {}, en-têtes à {})", "synchronizing (UTXO set at {}, headers at {})"),
    ("dernier bloc daté trop loin devant l'horloge : attente", "last block dated too far ahead of the clock: waiting"),
    ("prev_block ne prolonge pas la pointe", "prev_block does not extend the tip"),
    ("la chaîne vient de changer : bloc écarté", "the chain just changed: block discarded"),
    ("bloc gardé hors de la chaîne active", "block kept outside the active chain"),
    ("{} : mot de passe du nœud requis, passer par `monnaie chain`", "{}: node password required, use `monnaie chain`"),
    ("{} : réservé au regtest", "{}: regtest only"),
    ("hash de bloc attendu", "block hash expected"),
    ("bloc inconnu ou invalide", "unknown or invalid block"),
    ("hauteur inconnue", "unknown height"),
    ("transaction illisible : {}", "transaction cannot be read: {}"),
    ("transaction refusée : {}", "transaction rejected: {}"),
    ("méthode RPC inconnue : {}", "unknown RPC method: {}"),
    ("RPC {} error: {}", "RPC {} error: {}"),
    ("nom trop long ou caractère interdit", "name too long or forbidden character"),
    ("bits invalide", "invalid bits"),
    ("height attendu", "height expected"),
    ("nombre de blocs attendu", "number of blocks expected"),
    ("adresse attendue", "address expected"),
    ("liste de scripts hex attendue", "list of hex scripts expected"),
    ("script hex invalide", "invalid hex script"),
    ("au plus {} scripts par appel", "at most {} scripts per call"),
    ("generate : au plus {} blocs par appel", "generate: at most {} blocks per call"),
    ("hex de transaction attendu", "transaction hex expected"),
    ("hex bloc attendu", "block hex expected"),
    ("hex invalide", "invalid hex"),
    ("parse bloc: {}", "parsing block: {}"),
    ("trop de demandes, réessayez", "too many requests, try again"),
    ("nœud indisponible", "node unavailable"),
    ("blocs inconnus", "unknown blocks"),
    ("bloc inconnu", "unknown block"),
    ("transaction inconnue", "unknown transaction"),
    ("txid attendu", "expected a txid"),
    (
        "transactions en cours de lecture, réessayez",
        "still reading transactions, try again",
    ),
    ("adresse invalide", "invalid address"),
    ("en-tête absent", "header missing"),
    ("bloc absent", "block missing"),
    ("hauteur ou empreinte attendue", "height or hash expected"),
    ("hauteur invalide", "invalid height"),
    ("consensus: parent invalide", "consensus: invalid parent"),
    ("trop d'en-têtes hors chaîne", "too many headers outside the chain"),
    ("descend d'un bloc invalide", "descends from an invalid block"),
    ("hauteur {} absente de la chaîne active", "height {} is not in the active chain"),
    ("en-tête {} manquant", "header {} missing"),
    ("en-tête {} mal chaîné", "header {} badly linked"),
    ("fichier d'en-têtes invalide", "invalid header file"),
    ("en-tête manquant pour MTP", "header missing for the median time"),
    ("en-tête qui ne prolonge pas la pointe", "header does not extend the tip"),
    ("enregistrement de bloc corrompu", "corrupted block record"),
    ("fsync raté", "fsync failed"),
    ("les frais viennent de changer : vérifiez, puis recommencez", "the fee just changed: check it, then try again"),
    ("format attendu ADRESSE.worker", "expected ADDRESS.worker"),
    ("worker vide ou adresse absente", "empty worker name or missing address"),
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
    ("bloc {}", "block {}"),
    ("aucune", "none"),
    // Les plus vagues.
    ("{} illisible : {}", "{} cannot be read: {}"),
    ("{} mots sur {}", "{} of {} words"),
    ("{} : {}", "{}: {}"),
    ("{} ; {}", "{}; {}"),
];

/// Pour les essais : textes français de ces sources que la table ne connaît pas.
#[doc(hidden)]
pub fn untranslated(sources: &[&str], internal: &[&str]) -> Vec<String> {
    let mut missing = Vec::new();
    for source in sources {
        let code = source.split("#[cfg(test)]\nmod tests").next().unwrap();
        let code = code
            .split("#[cfg(test)]\npub(crate) mod tests")
            .next()
            .unwrap();
        for text in literals(code) {
            let french = text.chars().any(|c| "éèêàçœÉÀ«".contains(c)) || text.contains(' ');
            let french = french && !text.starts_with('%') && text != " ";
            let filled = fill(&text);
            if french && !internal.contains(&text.as_str()) && to_english(&filled, 0) == filled {
                missing.push(text);
            }
        }
    }
    missing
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_and_nested_messages() {
        assert_eq!(
            to_english("Au moins 8 caractères.", 0),
            "At least 8 characters."
        );
        let nested = "rien n'a été envoyé : /home/a/wallet.json illisible : disque plein";
        assert_eq!(
            to_english(nested, 0),
            "nothing was sent: /home/a/wallet.json cannot be read: disque plein"
        );
        assert_eq!(
            to_english("Immature (3 confirmations sur 100)", 0),
            "Immature (3 confirmations of 100)"
        );
        for (f, e) in TABLE {
            assert_eq!(f.matches("{}").count(), e.matches("{}").count(), "{f}");
        }
    }

    #[test]
    fn hostile_text_is_bounded() {
        let long = "pair x : ".repeat(200_000);
        assert_eq!(to_english(&long, 0), long);
        // Assez court pour être traduit, mais emboîté des centaines de fois.
        let nested = "pair : ".repeat(500);
        assert!(to_english(&nested, 0).matches("pair").count() > 400);
    }

    /// Ce que le programme affiche a sa traduction : tout texte français de ces fichiers.
    #[test]
    fn nothing_is_left_in_french() {
        const INTERNAL: &[&str] = &[
            "BDLXS monnaie v{}",
            "genesis_time: {time},",
            "genesis_nonce: {nonce},",
            "genesis_message: {message:?},",
            "genesis_merkle_root: \"{}\",",
            "genesis_hash: \"{}\",",
            "Wallet {{ network: {}, keys: {} }}",
            "32 octets",
            "{:>2}. {w:<10}{end}",
            "toute longueur",
            "Bitcoin seed",
            "{}: {e}",
            "final {} {}\n",
            "chosen {}\n",
            "clock {}\n",
            "seen {} {}\n",
            "Malformed share",
            "Invalid job id",
            "Block expired",
            "Low difficulty share",
            "Duplicate share",
            "Invalid BXL address",
            "Wrong result",
            "RandomX mining has not started yet",
            "Server busy",
            " .,;-_/:?@()",
            "CPU turn is over, waiting for the next SHA-256d block",
            "cb parse: {e}",
            "unknown method",
            "check_basic: {e}",
            "consensus: {r}",
            "consensus: {e}",
            "connect_block: {e}",
            "BDLXS testnet 24/12/2026",
            "Euronews 22/12/2026 L'Europe durcit le ton face à la Chine, mais est-elle prête à en payer le prix ?",
        ];
        let missing = untranslated(
            &[
                include_str!("main.rs"),
                include_str!("wallet.rs"),
                include_str!("walletlock.rs"),
                include_str!("words.rs"),
                include_str!("address.rs"),
                include_str!("node.rs"),
                include_str!("net.rs"),
                include_str!("finality.rs"),
                include_str!("rpcauth.rs"),
                include_str!("pool.rs"),
                include_str!("pool_id.rs"),
                include_str!("cpu_pool.rs"),
                include_str!("explorer.rs"),
                include_str!("params.rs"),
                include_str!("genesis.rs"),
                include_str!("chainstate.rs"),
                include_str!("headertree.rs"),
                include_str!("peerlogic.rs"),
                include_str!("store.rs"),
                include_str!("mempool.rs"),
            ],
            INTERNAL,
        );
        assert!(missing.is_empty(), "sans traduction : {missing:#?}");
    }
}
