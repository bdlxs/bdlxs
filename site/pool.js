"use strict";
const $ = (id) => document.getElementById(id);

// Tout texte reçu passe par textContent : rien n'est lu comme du HTML.
function el(tag, content, attrs = {}) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
  e.append(...[].concat(content).map((c) => (c instanceof Node ? c : String(c))));
  return e;
}

const number = (n, digits = 0) => n.toLocaleString("fr-FR", { maximumFractionDigits: digits });
const coins = (v) => `${number(v / 1e8, 8)} BXL`;
const when = (t) => new Date(t * 1000).toLocaleString("fr-FR");
const short = (s) => (s.length > 24 ? `${s.slice(0, 12)}…${s.slice(-8)}` : s);

function rate(h) {
  const units = ["H/s", "kH/s", "MH/s", "GH/s", "TH/s", "PH/s", "EH/s"];
  let i = 0;
  while (h >= 1000 && i < units.length - 1) {
    h /= 1000;
    i++;
  }
  return `${number(h, 2)} ${units[i]}`;
}

async function api(path) {
  const r = await fetch(`/api/v1/${path}`);
  const data = await r.json();
  if (!r.ok) throw new Error(data.error);
  return data;
}

const blockLink = (h) => el("a", number(h), { href: `#bloc/${h}` });
const minerLink = (a) => (a ? el("a", short(a), { href: `#mineur/${a}`, title: a }) : "—");
const row = (cells) => el("tr", cells.map((c) => el("td", [].concat(c))));
const line = (name, value) => el("tr", [el("th", name, { scope: "row" }), el("td", [].concat(value), { class: "long" })]);
const wide = (table) => el("div", table, { class: "wide" });

let oldest = null;
let paged = false;

async function loadStatus() {
  const s = await api("status");
  const n = s.network;
  const facts = [
    ["Bloc actuel", number(n.height)],
    ["Difficulté", number(n.difficulty)],
    ["Puissance du réseau (estimée)", rate(n.hashrate)],
    ["Temps moyen entre blocs", n.spacing === null ? "—" : `${number(n.spacing)} s`],
    ["Récompense", coins(n.reward)],
    ["Pièces créées", coins(n.supply)],
    ["Mineurs sur la pool", number(s.pool.miners)],
    ["Puissance de la pool (estimée)", rate(s.pool.hashrate)],
  ];
  $("facts").replaceChildren(...facts.map(([k, v]) => el("div", [el("dt", k), el("dd", v)])));
  if (s.stratum) $("stratum").textContent = `stratum+tcp://${s.stratum}`;
  $("state").textContent = `Dernier bloc : ${when(n.time)}`;
}

function showBlocks(list, append) {
  const rows = list.map((b) => row([blockLink(b.height), when(b.time), number(b.txs - 1), minerLink(b.miner)]));
  if (append) $("blocks").append(...rows);
  else $("blocks").replaceChildren(...rows);
  if (list.length) oldest = list[list.length - 1].height;
  $("older").hidden = !oldest;
}

async function showBlock(id) {
  const b = await api(`block/${encodeURIComponent(id)}`);
  const nav = [el("a", "← Accueil", { href: "#" })];
  if (b.height > 0) nav.push(" · ", el("a", "Bloc précédent", { href: `#bloc/${b.height - 1}` }));
  if (b.confirmations > 1) nav.push(" · ", el("a", "Bloc suivant", { href: `#bloc/${b.height + 1}` }));
  const txs = b.txs.map((t) =>
    row([
      el("span", short(t.txid), { title: t.txid }),
      t.coinbase ? "Récompense" : "Envoi",
      t.outputs.filter((o) => o.value > 0).map((o) => el("div", [coins(o.value), " → ", minerLink(o.address)])),
    ]),
  );
  const parts = [
    el("p", nav),
    el("h2", `Bloc ${number(b.height)}`),
    wide(el("table", [
      line("Empreinte", el("code", b.hash)),
      line("Heure", when(b.time)),
      line("Trouvé par", minerLink(b.miner)),
      line("Confirmations", number(b.confirmations) + (b.final ? " (définitif)" : "")),
      line("Difficulté", number(b.difficulty)),
      line("Taille", `${number(b.size)} octets`),
    ])),
    el("h2", "Transactions"),
    wide(el("table", txs)),
  ];
  if (b.tx_count > b.txs.length) parts.push(el("p", `${b.txs.length} premières sur ${number(b.tx_count)}.`));
  return parts;
}

async function showMiner(address) {
  const m = await api(`miner/${encodeURIComponent(address)}`);
  const parts = [
    el("p", el("a", "← Accueil", { href: "#" })),
    el("h2", "Mineur"),
    el("p", el("code", m.address)),
  ];
  if (!m.workers.length) {
    parts.push(el("p", "Cette adresse n'a pas miné ici depuis le dernier démarrage de la pool."));
    return parts;
  }
  const head = ["Appareil", "État", "Puissance", "Parts bonnes", "Refusées", "Blocs", "Dernière part"];
  parts.push(
    el("p", `Puissance estimée : ${rate(m.hashrate)}`),
    wide(el("table", [
      el("thead", el("tr", head.map((h) => el("th", h, { scope: "col" })))),
      el("tbody", m.workers.map((w) =>
        row([
          w.name,
          w.online ? "connecté" : "absent",
          rate(w.hashrate),
          number(w.accepted),
          number(w.rejected),
          number(w.blocks),
          w.last_share === null ? "—" : `il y a ${number(w.last_share)} s`,
        ]),
      )),
    ])),
    el("p", "Chiffres comptés depuis le dernier démarrage de la pool.", { class: "soft" }),
  );
  return parts;
}

let turn = 0;
async function route() {
  const mine = ++turn;
  const [kind, id] = decodeURIComponent(location.hash.slice(1)).split("/");
  const page = { bloc: showBlock, mineur: showMiner }[kind];
  $("home").hidden = !!page;
  $("detail").hidden = !page;
  if (!page) return;
  $("detail").replaceChildren(el("p", "Chargement…"));
  let parts;
  try {
    parts = await page(id || "");
  } catch (e) {
    parts = [el("p", el("a", "← Accueil", { href: "#" })), el("p", `Introuvable : ${e.message}`)];
  }
  // Une autre page a pu être demandée entre-temps.
  if (mine === turn) $("detail").replaceChildren(...parts);
}

async function refresh() {
  try {
    await loadStatus();
    if (!paged) showBlocks(await api("blocks"), false);
  } catch {
    $("state").textContent = "La pool ne répond pas pour l'instant. Nouvel essai dans 20 secondes.";
  }
}

$("search").addEventListener("submit", (e) => {
  e.preventDefault();
  const w = $("wanted").value.trim();
  if (!w) return;
  const isBlock = /^\d+$/.test(w) || /^[0-9a-f]{64}$/i.test(w);
  location.hash = `${isBlock ? "bloc" : "mineur"}/${encodeURIComponent(w)}`;
});
$("older").addEventListener("click", async () => {
  if (!oldest) return;
  paged = true;
  try {
    showBlocks(await api(`blocks/${oldest - 1}`), true);
  } catch {
    $("state").textContent = "Blocs indisponibles pour l'instant.";
  }
});
addEventListener("hashchange", route);
route();
refresh();
setInterval(() => document.hidden || refresh(), 20000);
