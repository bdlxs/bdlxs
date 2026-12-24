"use strict";
// Portefeuille en ligne. Les calculs (clés, mots, signature) sont dans wallet.wasm : le même code que
// le portefeuille à télécharger. Ici : l'affichage, le fichier gardé dans ce navigateur, et les
// questions au nœud. Mots, clés et mot de passe ne partent jamais dans une demande.
const $ = (id) => document.getElementById(id);
const FILE = "bdlxs-wallet";
const SENT = "bdlxs-wallet-sent";
const COIN = "BXL";

let network = null;
let words = null; // Seulement pendant la création.
let restoring = false;
let pending = null; // Envoi à confirmer.
let onPassword = null;
let working = false;

const read = () => localStorage.getItem(FILE);

// ---- Le module

let compiled = null;
function code() {
  compiled ??= fetch(document.body.dataset.wasm)
    .then((r) => {
      if (!r.ok) throw new Error();
      return r.arrayBuffer();
    })
    .then((b) => WebAssembly.compile(b))
    .catch(() => {
      compiled = null;
      throw new Error(t("Le portefeuille n'a pas pu se charger. Rechargez la page.", "The wallet could not load. Reload the page."));
    });
  return compiled;
}

// Une mémoire neuve à chaque appel, jetée ensuite : rien de secret n'y reste.
async function once(request) {
  const module = await code();
  let memory;
  const random = (to, len) => crypto.getRandomValues(new Uint8Array(memory.buffer, to, len));
  const { exports } = await WebAssembly.instantiate(module, { env: { random } });
  memory = exports.memory;
  const input = new TextEncoder().encode(JSON.stringify(request));
  const at = exports.room(input.length);
  new Uint8Array(memory.buffer, at, input.length).set(input);
  const out = exports.ask(at, input.length);
  const len = new DataView(memory.buffer).getUint32(out, true);
  return JSON.parse(new TextDecoder().decode(new Uint8Array(memory.buffer, out + 4, len)));
}

const wait = (ms) => new Promise((ok) => setTimeout(ok, ms));

// Une question au nœud. Trop de demandes : on attend un peu. Un envoi, lui, n'est jamais répété.
async function node(method, params) {
  const down = t("Le réseau ne répond pas. Réessayez dans un instant.", "The network is not answering. Try again in a moment.");
  for (let i = 0; ; i++) {
    let r;
    try {
      r = await fetch("/api/v1/wallet", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ method, params }),
      });
    } catch {
      return { failed: down };
    }
    if (r.ok) return r.json().catch(() => ({ failed: down }));
    if (r.status !== 503 || i >= 15) return { failed: down };
    await wait(400 + Math.random() * 400);
  }
}

async function ask(op, more = {}) {
  if (!network) {
    const r = await node("getblockchaininfo", []);
    if (r.failed || r.error) throw new Error(r.failed || r.error);
    network = r.result.chain;
  }
  const answers = [];
  for (;;) {
    const r = await once({ op, network, lang: root.lang, answers, ...more });
    if (r.error) throw new Error(r.error);
    if (!r.need) return r;
    const a = await node(r.need.method, r.need.params);
    if (a.failed) {
      // Un envoi sans réponse est peut-être parti : le module sait le dire.
      if (op !== "broadcast") throw new Error(a.failed);
      a.error = a.failed;
    }
    answers.push({ ...r.need, ...a });
  }
}

// ---- Le fichier

// `before` : ce qui a été lu. Un autre onglet a pu l'enregistrer entre-temps : ne rien écraser.
function store(before, file) {
  if (read() !== before) {
    throw new Error(t("Le portefeuille a changé dans un autre onglet. Rechargez la page.", "The wallet changed in another tab. Reload the page."));
  }
  try {
    localStorage.setItem(FILE, file);
  } catch {
    // Vérifié juste après.
  }
  if (read() !== file) {
    throw new Error(t("Ce navigateur refuse d'enregistrer le portefeuille. Rien n'a été fait.", "This browser refuses to save the wallet. Nothing was done."));
  }
}

function sentList() {
  try {
    const list = JSON.parse(localStorage.getItem(SENT));
    return Array.isArray(list) ? list : [];
  } catch {
    return [];
  }
}

// ---- L'affichage

const parts = ["start", "words", "check", "restore", "secret", "home"];
function show(name) {
  for (const p of parts) $(p).hidden = p !== name;
  scrollTo(0, 0);
}

function note(text, bad = false) {
  $("note").textContent = text;
  $("note").classList.toggle("bad", bad);
  $("note").hidden = !text;
  if (text) $("note").scrollIntoView({ block: "nearest" });
}

// Un seul travail à la fois, boutons éteints pendant ce temps.
async function work(action) {
  if (working) return;
  working = true;
  const buttons = [...document.querySelectorAll(".wallet button")].filter((b) => !b.disabled);
  for (const b of buttons) b.disabled = true;
  note(t("Un instant…", "One moment…"));
  await wait(30); // Laisse la page s'afficher avant un calcul.
  try {
    note((await action()) || "");
  } catch (e) {
    note(e instanceof WebAssembly.RuntimeError ? t("Le calcul a échoué, peut-être par manque de mémoire. Rechargez la page.", "The calculation failed, maybe for lack of memory. Reload the page.") : e.message, true);
  } finally {
    working = false;
    for (const b of buttons) b.disabled = false;
  }
}

const clear = (...ids) => ids.forEach((id) => ($(id).value = ""));
const list = (id, text) => $(id).replaceChildren(...text.split(" ").map((w) => Object.assign(document.createElement("li"), { textContent: w })));

function drawSent() {
  const all = sentList();
  $("sentbox").hidden = !all.length;
  $("sent").replaceChildren(
    ...all.map((s) => {
      const li = document.createElement("li");
      const when = new Date(s.time).toLocaleString(t("fr-FR", "en-GB"));
      li.textContent = `${when} : ${s.amount} ${COIN} ${t("vers", "to")} ${s.to} (txid ${s.txid})`;
      return li;
    }),
  );
}

async function refresh() {
  const v = await ask("view", { file: read() });
  $("available").textContent = `${v.available} ${COIN}`;
  $("maturing").textContent = `${v.maturing} ${COIN}`;
  $("growing").hidden = !v.growing;
  $("recent").textContent = v.recent ? `${v.recent} ${COIN}` : "";
  $("fresh").hidden = $("freshwhy").hidden = !v.recent;
  if ($("address").textContent !== v.address) {
    $("address").textContent = v.address;
    const { width, path } = await ask("qr", { text: v.address });
    const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
    p.setAttribute("d", path);
    $("qr").setAttribute("viewBox", `-3 -3 ${width + 6} ${width + 6}`);
    $("qr").replaceChildren(p);
  }
}

async function open() {
  closeAsk();
  cancelPay();
  drawSent();
  show("home");
  await refresh();
}

function restart() {
  words = null;
  clear("typed", "pass1", "pass2");
  $("list").replaceChildren();
  $("asked").replaceChildren();
  note("");
  show("start");
}

// ---- Création et restauration

let places = [];
$("new").onclick = () =>
  work(async () => {
    words = (await ask("words")).words;
    list("list", words);
    show("words");
  });
$("old").onclick = () => {
  note("");
  show("restore");
  $("typed").focus();
};
for (const b of document.querySelectorAll(".back")) b.onclick = restart;
document.querySelector(".again").onclick = () => {
  note("");
  show("words");
};

$("written").onclick = () => {
  const r = crypto.getRandomValues(new Uint32Array(24));
  places = [...r.keys()].sort((a, b) => r[a] - r[b]).slice(0, 3).sort((a, b) => a - b);
  $("asked").replaceChildren(
    ...places.flatMap((n) => {
      const id = `word${n}`;
      const label = Object.assign(document.createElement("label"), { htmlFor: id, textContent: `${t("Mot n°", "Word no.")} ${n + 1}` });
      const input = Object.assign(document.createElement("input"), { id, required: true, autocomplete: "off", autocapitalize: "none", spellcheck: false });
      return [label, input];
    }),
  );
  note("");
  show("check");
  $(`word${places[0]}`).focus();
};

$("checkform").onsubmit = (e) => {
  e.preventDefault();
  const right = words.split(" ");
  if (places.some((n) => $(`word${n}`).value.trim().toLowerCase() !== right[n])) {
    note(t("Un mot n'est pas le bon. Regardez votre papier, ou revoyez les mots.", "One word is not right. Look at your paper, or see the words again."), true);
    return;
  }
  restoring = false;
  note("");
  show("secret");
  $("pass1").focus();
};

$("restoreform").onsubmit = (e) => {
  e.preventDefault();
  work(async () => {
    const typed = $("typed").value.trim().toLowerCase().split(/\s+/).join(" ");
    await ask("check", { words: typed });
    words = typed;
    restoring = true;
    clear("typed");
    show("secret");
  });
};

$("secretform").onsubmit = (e) => {
  e.preventDefault();
  const password = $("pass1").value;
  if (password !== $("pass2").value) {
    note(t("Les deux mots de passe sont différents.", "The two passwords are different."), true);
    return;
  }
  work(async () => {
    const { file } = await ask(restoring ? "restore" : "create", { words, password });
    store(null, file);
    words = null;
    clear("pass1", "pass2");
    $("list").replaceChildren();
    $("asked").replaceChildren();
    // Demande au navigateur de ne pas l'effacer de lui-même quand la place manque.
    navigator.storage?.persist?.().catch(() => {});
    await open();
    return restoring ? t("Portefeuille retrouvé.", "Wallet restored.") : t("Portefeuille créé. Gardez bien votre papier.", "Wallet created. Keep your paper safe.");
  });
};

// ---- Recevoir

$("copy").onclick = async () => {
  try {
    await navigator.clipboard.writeText($("address").textContent);
    note(t("Adresse copiée.", "Address copied."));
  } catch {
    getSelection().selectAllChildren($("address"));
    note(t("Adresse sélectionnée : copiez-la.", "Address selected: copy it."));
  }
};
$("another").onclick = () =>
  work(async () => {
    const before = read();
    store(before, (await ask("address", { file: before })).file);
    await refresh();
    return t("Nouvelle adresse. Les anciennes marchent toujours.", "New address. The old ones still work.");
  });

// ---- Envoyer

function cancelPay() {
  pending = null;
  clear("paypass");
  $("payform").hidden = true;
  $("sendform").hidden = false;
}
$("cancel").onclick = () => {
  note("");
  cancelPay();
};

$("sendform").onsubmit = (e) => {
  e.preventDefault();
  work(async () => {
    const to = $("to").value.trim();
    const amount = $("amount").value.trim().replace(",", ".");
    const p = await ask("prepare", { file: read(), to, amount });
    pending = { to, amount, fee: p.fee };
    $("payto").textContent = to;
    $("payamount").textContent = `${p.amount} ${COIN}`;
    $("payfee").textContent = `${p.fee} ${COIN}`;
    $("paytotal").textContent = `${p.total} ${COIN}`;
    $("sendform").hidden = true;
    $("payform").hidden = false;
    $("paypass").focus();
    return t("Vérifiez bien l'adresse : un envoi ne s'annule pas.", "Check the address carefully: a payment cannot be undone.");
  });
};

$("payform").onsubmit = (e) => {
  e.preventDefault();
  work(async () => {
    const before = read();
    const { file, hex } = await ask("sign", { file: before, password: $("paypass").value, ...pending });
    // L'adresse de la monnaie rendue est enregistrée avant l'envoi.
    if (file) store(before, file);
    const { to, amount } = pending;
    cancelPay();
    const { txid } = await ask("broadcast", { hex });
    clear("to", "amount");
    try {
      localStorage.setItem(SENT, JSON.stringify([{ txid, to, amount, time: Date.now() }, ...sentList()].slice(0, 50)));
    } catch {
      // La liste n'est qu'un aide-mémoire.
    }
    drawSent();
    return t("Envoyé. Le solde change au prochain bloc, dans une minute environ.", "Sent. The balance changes with the next block, in about a minute.");
  });
};

// ---- Garder

function closeAsk() {
  onPassword = null;
  clear("askpass");
  $("askform").hidden = true;
  $("shown").hidden = true;
  $("shownlist").replaceChildren();
}
function askPassword(why, then) {
  closeAsk();
  note("");
  onPassword = then;
  $("askwhy").textContent = why;
  $("askform").hidden = false;
  $("askpass").focus();
}
$("askno").onclick = closeAsk;
$("hide").onclick = closeAsk;
$("askform").onsubmit = (e) => {
  e.preventDefault();
  work(async () => {
    const { words: found } = await ask("show", { file: read(), password: $("askpass").value });
    const then = onPassword;
    closeAsk();
    return then(found);
  });
};

$("reveal").onclick = () =>
  askPassword(t("Personne ne doit voir votre écran.", "Make sure nobody can see your screen."), (found) => {
    list("shownlist", found);
    $("shown").hidden = false;
  });
$("forget").onclick = () =>
  askPassword(
    t("Ce portefeuille sera effacé de ce navigateur. Sans vos 24 mots sur papier, ses pièces seront perdues.", "This wallet will be erased from this browser. Without your 24 words on paper, its coins will be lost."),
    () => {
      localStorage.removeItem(FILE);
      localStorage.removeItem(SENT);
      $("address").textContent = "";
      restart();
      return t("Portefeuille retiré de ce navigateur.", "Wallet removed from this browser.");
    },
  );
$("save").onclick = () => {
  const url = URL.createObjectURL(new Blob([read()], { type: "application/json" }));
  const a = Object.assign(document.createElement("a"), { href: url, download: "wallet.json" });
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
  note(t("Copie téléchargée. Elle s'ouvre avec votre mot de passe, dans le portefeuille à télécharger.", "Copy downloaded. It opens with your password, in the downloadable wallet."));
};

// ---- Départ

addEventListener("storage", (e) => {
  if (e.key === FILE || e.key === null) location.reload();
});
addEventListener("lang", () => {
  note("");
  drawSent();
});
setInterval(() => {
  if (!working && !$("home").hidden && !document.hidden) refresh().catch(() => {});
}, 30_000);

let stored = null;
try {
  stored = read();
  localStorage.setItem("bdlxs-test", "1");
  localStorage.removeItem("bdlxs-test");
  if (stored) work(open);
  else show("start");
} catch {
  note(t("Ce navigateur ne permet pas d'enregistrer un portefeuille.", "This browser does not allow saving a wallet."), true);
}
