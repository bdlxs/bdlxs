"use strict";
const $ = (id) => document.getElementById(id);

// Tout texte reçu passe par textContent : rien n'est lu comme du HTML.
function el(tag, content, attrs = {}) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
  if (Array.isArray(content)) e.append(...content.map((c) => (c instanceof Node ? c : document.createTextNode(String(c)))));
  else if (content instanceof Node) e.append(content);
  else e.textContent = content;
  return e;
}

const locale = () => t("fr-FR", "en-GB");
const number = (n, digits = 0) => n.toLocaleString(locale(), { maximumFractionDigits: digits });
const coins = (v) => `${number(v / 1e8, 8)} BXL`;
// Secondes, puis minutes et heures dès que le nombre devient long.
const duration = (s) => (s < 180 ? `${number(s)} s` : s < 10800 ? `${number(s / 60)} min` : `${number(s / 3600, 1)} h`);
const when = (t) => new Date(t * 1000).toLocaleString(locale());
const short = (s) => (s.length > 24 ? `${s.slice(0, 12)}…${s.slice(-8)}` : s);

function rate(h) {
  const units = ["H/s", "kH/s", "MH/s", "GH/s", "TH/s", "PH/s", "EH/s", "ZH/s"];
  let i = 0;
  while (h >= 1000 && i < units.length - 1) {
    h /= 1000;
    i++;
  }
  return `${number(h, 2)} ${units[i]}`;
}

async function api(path) {
  const r = await fetch(`api/v1/${path}`);
  if (r.status === 404) throw new Error(t("Rien trouvé. Vérifiez le numéro ou l'adresse.", "Nothing found. Check the number or address."));
  if (!r.ok) throw new Error(t("La pool est occupée. Réessayez dans quelques secondes.", "The pool is busy. Try again in a few seconds."));
  return r.json();
}

const blockLink = (h) => el("a", number(h), { href: `#bloc/${h}` });
const minerLink = (a) => (a ? el("a", short(a), { href: `#mineur/${a}`, title: a }) : t("inconnu", "unknown"));
const row = (cells) => el("tr", cells.map((c) => el("td", [].concat(c))));
const line = (name, value) => el("tr", [el("th", name, { scope: "row" }), el("td", [].concat(value), { class: "long" })]);
const wide = (table) => el("div", table, { class: "wide" });

// Où en est la récompense d'un bloc : elle se dépense après `maturity` blocs, ou jamais s'il est orphelin.
const stateBar = (height, orphan = false) => progressBar(tip - height + 1, maturity, orphan);
function progressBar(confirmations, maturity, orphan) {
  const done = Math.max(0, Math.min(maturity, confirmations));
  const ready = done >= maturity;
  const kind = orphan ? "orphan" : ready ? "ready" : "growing";
  const text = orphan ? t("Orphelin", "Orphaned") : ready ? t("Mature", "Mature") : `Maturation ${done}/${maturity}`;
  const help = {
    orphan: t("Un autre bloc a gagné : pas de récompense", "Another block won: no reward"),
    ready: t("La récompense peut être dépensée", "The reward can be spent"),
    growing: t(`Récompense utilisable dans ${maturity - done} blocs`, `Reward can be spent in ${maturity - done} blocks`),
  }[kind];
  const bar = el("progress", [], { class: "bar", value: orphan ? 1 : done / Math.max(1, maturity), "aria-hidden": "true" });
  return el("div", [bar, text], { class: `state ${kind}`, title: help });
}

let tip = 0;
let maturity = 100;
let orphans = [];
let oldest = null;
let paged = false;

let servers = {};
function showMining() {
  const coin = $("mining-coin").value;
  const merged = coin === "BTC_NMC";
  // BXL aux processeurs : un autre algorithme, sur un autre serveur.
  const cpu = coin === "BXL_RANDOMX";
  const label = merged ? "BTC + NMC" : cpu ? "BXL" : coin;
  const names = { SOLO: "Solo", PPLNS: "PPLNS", PROP: "PROP" };
  const schemes = Object.keys(names).filter((m) => servers[m === "SOLO" ? coin : `${coin}_${m}`]?.stratum);
  const scheme = schemes.includes($("mining-mode").value) ? $("mining-mode").value : schemes[0] ?? "SOLO";
  // Refaire la liste refermerait le menu ouvert.
  if ([...$("mining-mode").options].map((o) => o.value).join() !== schemes.join()) {
    $("mining-mode").replaceChildren(...schemes.map((m) => el("option", names[m], { value: m })));
    $("mining-mode").value = scheme;
  }
  $("mode-choice").hidden = schemes.length < 2;
  const server = servers[scheme === "SOLO" ? coin : `${coin}_${scheme}`];
  const ready = Boolean(server?.stratum);
  $("mining-config").hidden = !ready;
  $("bxl-wallet").hidden = !ready || !(cpu || coin === "BXL");
  // La porte commune reconnaît TLS et V2 toute seule. Le solo BXL garde sa propre adresse en V1.
  const own = coin === "BXL" && scheme === "SOLO";
  const door = own ? servers.BXL_PPLNS?.stratum : server?.stratum;
  const choice = ready && !cpu && Boolean(door?.endsWith(":22045"));
  // Litecoin Cash réserve des bits que V2 ne sait pas protéger : V1 seulement.
  const lcc = coin === "LCC";
  $("link-sv2").hidden = $("link-sv2").disabled = lcc;
  if (lcc && $("mining-link").value === "sv2") $("mining-link").value = "tcp";
  const link = choice ? $("mining-link").value : "tcp";
  $("link-choice").hidden = !choice;
  $("tls-help").hidden = link !== "ssl";
  $("sv2-help").hidden = $("pool-key").hidden = link !== "sv2";
  $("password-row").hidden = link === "sv2";
  $("mining-status").textContent = ready
    ? `${names[scheme]} · ${cpu ? "RandomX" : "SHA-256d"}${lcc ? t(". Stratum V1 seulement. Un Bitaxe y perd environ la moitié de sa puissance.", ". Stratum V1 only. A Bitaxe loses about half of its hashrate here.") : ""}`
    : t(`Minage ${label} indisponible pour le moment.`, `${label} mining is currently unavailable.`);
  $("stratum").textContent = ready ? { tcp: "stratum+tcp://", ssl: "stratum+ssl://", sv2: "stratum2+tcp://" }[link] + (link === "tcp" ? server.stratum : door) : "";
  const address = merged
    ? t("ADRESSE_BTC+ADRESSE_NMC", "BTC_ADDRESS+NMC_ADDRESS")
    : t(`ADRESSE_${label}`, `${label}_ADDRESS`);
  const prefix = { BCH: "bitcoincash:", XEC: "ecash:" }[coin] || "";
  // Une seule adresse pour tout, sauf le solo BXL : le mot de passe dit quoi miner.
  const usual = own ? link === "tcp" : scheme === "SOLO" && ["BXL_RANDOMX", "BTC", "BTC_NMC"].includes(coin);
  const password = usual ? "x" : `c=${coin},m=${scheme}`;
  $("worker-password").textContent = password;
  // V2 n'a pas de mot de passe : le choix suit le nom.
  $("worker-example").textContent = ready
    ? prefix + address + t(".salon", ".garage") + (link === "sv2" && !usual ? `/${password}` : "")
    : "";
  const field = link === "sv2" ? t("la fin du nom d'utilisateur", "the end of the username") : t("le mot de passe", "the password");
  $("solo-fee").textContent = ready ? number(server.fee) + " %" : "";
  if (scheme !== "SOLO") {
    const share = scheme === "PPLNS"
      ? t("selon les derniers calculs de chacun, sur une durée d'environ deux blocs", "by everyone's latest shares, over about two blocks of work")
      : t("selon les calculs de chacun depuis le bloc précédent", "by everyone's shares since the previous block");
    $("mining-help").textContent = t(
      `Recopiez bien ${field} : c'est ce qui choisit la monnaie et le mode. Dès que la pool trouve un bloc, ${100 - server.fee} % de la récompense est partagée entre les mineurs, ${share}. Le bloc paie directement votre adresse ${coin}. Un bloc ne peut payer qu'une vingtaine de mineurs : ${scheme === "PPLNS" ? "les plus petites parts peuvent ne pas être payées" : "les autres gardent leurs calculs pour le bloc suivant"}.`,
      `Copy ${field} exactly: it picks the coin and the mode. When the pool finds a block, ${100 - server.fee}% of the reward is split between miners, ${share}. The block pays your ${coin} address directly. A block can only pay about twenty miners: ${scheme === "PPLNS" ? "the smallest shares may go unpaid" : "the others keep their shares for the next block"}.`,
    );
    return;
  }
  if (coin === "XEC" && ready) {
    $("mining-help").textContent = t(
      `Utilisez une adresse ecash: complète. Les 2 % sont prélevés sur la part du mineur après les paiements obligatoires du réseau. Recopiez bien ${field} : c'est ce qui choisit la monnaie.`,
      `Use a full ecash: address. The 2% fee applies to the miner’s portion after mandatory network payments. Copy ${field} exactly: it picks the coin.`,
    );
    return;
  }
  if (merged) {
    $("mining-help").textContent = t(
      "Minage fusionné SHA-256d. Saisissez votre adresse Bitcoin puis votre adresse Namecoin, séparées par +. Chaque chaîne paie séparément si son bloc est accepté.",
      "SHA-256d merged mining. Enter your Bitcoin address followed by + and your Namecoin address. Each chain pays separately when it accepts a block.",
    );
    return;
  }
  if (cpu && ready) {
    const early = tip < 10_099;
    if (early) $("mining-status").textContent = t(
      `Solo · RandomX. Le minage commence au bloc 10 100 ; nous en sommes au bloc ${number(tip)}.`,
      `Solo · RandomX. Mining starts at block 10,100; we are at block ${number(tip)}.`,
    );
    $("mining-help").textContent = t(
      `Pour un ordinateur, avec XMRig : xmrig -a rx/0 -o ${server.stratum} -u ADRESSE_BXL.pc -p x. Si vous trouvez un bloc, vous recevez ${100 - server.fee} % de sa récompense. Il n'y a jamais deux blocs RandomX de suite : après chacun, XMRig affiche une déconnexion et attend le bloc SHA-256d suivant, parfois près d'une heure. C'est normal.`,
      `For a computer, with XMRig: xmrig -a rx/0 -o ${server.stratum} -u BXL_ADDRESS.pc -p x. If you find a block, you receive ${100 - server.fee}% of its reward. There are never two RandomX blocks in a row: after each one, XMRig shows a disconnection and waits for the next SHA-256d block, sometimes for almost an hour. This is normal.`,
    );
    return;
  }
  $("mining-help").textContent = ready ? t(
    `Réglez votre mineur sur ce serveur avec votre adresse ${coin}. Si vous trouvez un bloc, vous recevez ${100 - server.fee} % de la récompense en ${coin}, directement dans votre portefeuille.${usual ? "" : ` Recopiez bien ${field} : c'est ce qui choisit la monnaie.`}`,
    `Set this server and your ${coin} address on your miner. If you find a block, you receive ${100 - server.fee}% of its reward in ${coin} directly in your wallet.${usual ? "" : ` Copy ${field} exactly: it picks the coin.`}`,
  ) : "";
}
$("mining-coin").addEventListener("change", showMining);
$("mining-mode").addEventListener("change", showMining);
$("mining-link").addEventListener("change", showMining);

const showFacts = (id, list) => $(id).replaceChildren(...list.map(([k, v]) => el("div", [el("dt", k), el("dd", v)])));

let lastBlock = null;
const miningCode = (code) => code === "NMC" ? "BTC_NMC" : code;

function showHomeCoins() {
  const list = $("home-coins");
  const open = [...$("coins").children].flatMap(({ dataset, title }) => {
    const code = dataset.coin;
    const base = miningCode(code);
    const server = [base, `${base}_PPLNS`, `${base}_PROP`, ...(code === "BXL" ? ["BXL_RANDOMX"] : [])]
      .map((key) => servers[key]).find((entry) => entry?.stratum);
    return server ? [{ code, title, fee: server.fee }] : [];
  });
  const count = open.length;
  list.closest("section").hidden = !count;
  const fr = ["", "Une", "Deux", "Trois", "Quatre", "Cinq", "Six", "Sept", "Huit"];
  const en = ["", "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight"];
  $("home-coins-title").textContent = t(
    `${fr[count] ?? number(count)} ${count === 1 ? "monnaie" : "monnaies"}, le même mineur`,
    `${en[count] ?? number(count)} ${count === 1 ? "coin" : "coins"}, the same miner`,
  );
  const items = open.map(({ code, title, fee }) => el("li", el("a", [
    el("span", [el("strong", code), " ", el("span", title, { class: "muted" })]),
    el("span", t(`${number(fee)} %`, `${number(fee)}%`)),
  ], { href: `#miner/${code}` })));
  const key = JSON.stringify([root.lang, open]);
  if (key !== list.dataset.rendered) {
    list.replaceChildren(...items);
    list.dataset.rendered = key;
  }
}
const relative = (seconds) => {
  const minutes = Math.max(0, Math.floor(seconds / 60));
  const [value, unit] = minutes < 60 ? [minutes, "minute"]
    : minutes < 1440 ? [Math.floor(minutes / 60), "hour"]
      : [Math.floor(minutes / 1440), "day"];
  return new Intl.RelativeTimeFormat(locale(), { style: "short" }).format(-value, unit);
};

function showLastBlock() {
  $("home-latest").textContent = lastBlock === null ? "…" : relative(Date.now() / 1000 - lastBlock);
}

function showHome(s) {
  $("home-rate").textContent = Number.isFinite(s.pool.hashrate) ? rate(s.pool.hashrate) : "…";
  $("home-miners").textContent = Number.isFinite(s.pool.miners) ? number(s.pool.miners) : "…";
  $("home-found").textContent = Number.isFinite(s.pool.found) ? number(s.pool.found) : "…";
  lastBlock = Number.isFinite(s.network.time) ? s.network.time : null;
  showLastBlock();
  $("home-change").hidden = $("change").hidden;
  $("home-server").hidden = !servers.BXL.stratum;
  $("endpoint").textContent = servers.BXL.stratum ?? "…";
  $("endpoint").dataset.copyValue = `stratum+tcp://${servers.BXL.stratum}`;
  if (Number.isFinite(s.network.reward)) {
    for (const reward of document.querySelectorAll(".home-reward")) reward.textContent = number(s.network.reward / 1e8, 8);
  }
  showHomeCoins();
}

async function loadStatus() {
  let s;
  try {
    s = await api("status");
  } catch (error) {
    servers = {};
    showMining();
    throw error;
  }
  const n = s.network;
  tip = n.height;
  maturity = s.maturity;
  orphans = s.orphans;
  const facts = [
    [t("Bloc actuel", "Current block"), number(n.height)],
    [t("Difficulté", "Difficulty"), number(n.difficulty)],
    [t("Puissance du réseau, environ", "Network hashrate, roughly"), rate(n.hashrate)],
    [t("Temps moyen d'un bloc", "Average block time"), n.spacing === null ? "?" : duration(n.spacing)],
    [t("Définitif jusqu'au bloc", "Final up to block"), n.final_height === null ? "?" : el("span", number(n.final_height), { class: "final" })],
    [t("Pièces créées", "Coins so far"), coins(n.supply)],
  ];
  if (n.randomx) {
    facts.push(
      [t("RandomX, calculs par bloc", "RandomX, hashes per block"), n.randomx.difficulty === null ? "–" : number(n.randomx.difficulty)],
      [t("Puissance RandomX, environ", "RandomX hashrate, roughly"), rate(n.randomx.hashrate)],
      [t(`Blocs RandomX sur ${number(n.randomx.window)}`, `RandomX blocks out of ${number(n.randomx.window)}`), number(n.randomx.blocks)],
    );
  }
  const pool = [
    [t("Mineurs connectés", "Connected miners"), number(s.pool.miners)],
    [t("Puissance, environ", "Hashrate, roughly"), rate(s.pool.hashrate)],
  ];
  if (s.pool.randomx) {
    pool.push(
      [t("Processeurs connectés", "Connected CPUs"), number(s.pool.randomx.workers)],
      [t("Puissance RandomX, environ", "RandomX hashrate, roughly"), rate(s.pool.randomx.hashrate)],
    );
  }
  showFacts("facts", facts);
  showFacts("poolfacts", pool);
  solo = { scheme: "SOLO", state: "open", workers: s.pool.miners, hashrate: s.pool.hashrate, blocks_found: s.pool.found };
  showBxlModes();
  $("change").hidden = n.height >= 10_300;
  $("undone").hidden = !n.undone;
  if (n.undone) {
    const at = when(n.undone.time);
    $("undone").textContent = t(
      `Attention : ${n.undone.blocks} blocs ont été remplacés d'un coup (${at}). C'est peut-être une attaque. Attendez qu'un paiement soit définitif avant de le croire.`,
      `Warning: ${n.undone.blocks} blocks were replaced at once (${at}). This may be an attack. Do not trust a payment until it is final.`,
    );
  }
  servers = { ...s.mining_servers, BXL: { stratum: s.stratum, fee: s.fee ?? 0 } };
  showHome(s);
  $("mining-cpu").hidden = !servers.BXL_RANDOMX;
  showMining();
  $("state").textContent = `${t("Dernier bloc :", "Last block:")} ${when(n.time)}`;
}

// Garde la hauteur minimale, même si un bloc de plusieurs heures impose une autre échelle.
function cubeHeights(times, limit) {
  const minimum = 18;
  const rises = times.map((seconds) => 6.6 * Math.sqrt(Math.max(0, seconds)));
  const scale = Math.min(1, (limit - minimum) / Math.max(1, ...rises));
  return rises.map((rise) => minimum + rise * scale);
}

function svg(tag, attrs, ...children) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [key, value] of Object.entries(attrs)) node.setAttribute(key, value);
  node.append(...children);
  return node;
}

const narrowChain = matchMedia("(max-width: 48rem)");
const chains = new Map();

function drawChain(frame, chain) {
  const width = frame.clientWidth;
  const height = frame.clientHeight;
  if (!width || !height) return;
  const narrow = narrowChain.matches;
  const list = chain.blocks.slice(0, narrow ? 9 : 19).reverse();
  const key = JSON.stringify([width, height, root.lang, list, chain.blocks[list.length]]);
  if (key === chain.key) return;

  const start = frame.id === "home-rhythm" ? width * .025 : 6;
  const step = (width - start * 2) / (narrow ? 9 : 19);
  const half = step * .44;
  const depth = half * .5;
  const slope = narrow ? .8 : 2.2;
  const times = list.map((block, i) => {
    const previous = list[i - 1] ?? chain.blocks[list.length];
    return previous ? Math.max(0, block.time - previous.time) : null;
  });
  const ceiling = Math.min(height * .64, height - list.length * slope - depth * 2 - 60);
  const heights = cubeHeights(times, ceiling);
  const linked = frame.id !== "coin-rhythm";
  const tip = list.at(-1)?.height;
  const focused = frame.contains(document.activeElement) ? document.activeElement.getAttribute("href") : null;
  const graph = svg("svg", { class: "chain", width, height });
  list.forEach((block, i) => {
    const latest = i === list.length - 1;
    const randomx = linked && block.algorithm === "RandomX";
    const seconds = times[i];
    const elapsed = seconds === null ? t("durée inconnue", "unknown time") : duration(seconds);
    // Les autres monnaies ne disent pas l'algorithme de chaque bloc.
    const label = [`${t("Bloc", "Block")} ${number(block.height)}`, ...(linked ? [randomx ? "RandomX" : "SHA-256d"] : []), elapsed].join(" · ");
    const x = start + step * (i + .5);
    const y = height - 31 - i * slope;
    const h = heights[i];
    const top = y - h - depth;
    const left = x - half;
    const right = x + half;
    const topFace = `M${left} ${top} L${x} ${top - depth} ${right} ${top} ${x} ${top + depth} Z`;
    const leftFace = `M${left} ${top} L${x} ${top + depth} V${y} L${left} ${y - depth} Z`;
    const rightFace = `M${x} ${top + depth} L${right} ${top} V${y - depth} L${x} ${y} Z`;
    const outline = `M${left} ${top} L${x} ${top - depth} ${right} ${top} V${y - depth} L${x} ${y} ${left} ${y - depth} Z`;
    const cube = svg("g", { class: latest && tip > chain.tip && chain.tip !== null ? "cube new-cube" : "cube", "aria-hidden": "true" },
      svg("path", { class: "cube-top", d: topFace }),
      svg("path", { class: "cube-left", d: leftFace }),
      svg("path", { class: "cube-right", d: rightFace }),
      svg("path", { class: "cube-outline", d: outline }),
    );
    const item = svg(linked ? "a" : "g", {
      class: randomx ? "randomx" : "sha",
      "aria-label": label,
      ...(linked ? { href: `#bloc/${block.height}` } : { role: "img" }),
    }, svg("title", {}, label), cube);
    if (seconds > 300) {
      // Sur téléphone, les étiquettes proches alternent en hauteur.
      const offset = narrow && i % 2 ? 15 : 0;
      const time = narrow && seconds >= 3600 ? `${number(seconds / 3600, 1)} h` : elapsed;
      item.append(svg("text", { x, y: top - depth - 9 - offset, class: "chain-time", "aria-hidden": "true" }, time));
    }
    if (latest || i % 6 === 0) {
      item.append(svg("text", {
        x: latest ? right : i === 0 ? left : x, y: y + 22,
        "text-anchor": latest ? "end" : i === 0 ? "start" : "middle",
        class: "chain-height", "aria-hidden": "true",
      }, number(block.height)));
    }
    graph.append(item);
  });
  if (chain.tip === null) graph.classList.add("first-chain");
  const previous = frame.querySelector(".chain");
  if (previous) previous.replaceWith(graph);
  else frame.replaceChildren(graph);
  chain.key = key;
  chain.tip = tip ?? null;
  if (focused) [...graph.querySelectorAll("a")].find((a) => a.getAttribute("href") === focused)?.focus({ preventScroll: true });
}

const chainObserver = new ResizeObserver((entries) => {
  for (const { target } of entries) {
    const chain = chains.get(target);
    if (chain) drawChain(target, chain);
  }
});

function showChain(blocks, id) {
  const frame = $(id);
  if (!blocks.length) {
    chainObserver.unobserve(frame);
    chains.delete(frame);
    frame.replaceChildren(el("p", t("Aucun bloc disponible.", "No blocks available."), { class: "chain-message", role: "status" }));
    return;
  }
  if (!chains.has(frame)) {
    chains.set(frame, { tip: null });
    chainObserver.observe(frame);
  }
  const chain = chains.get(frame);
  chain.blocks = blocks;
  drawChain(frame, chain);
}

function showChainError(id) {
  const frame = $(id);
  if (!chains.has(frame)) {
    frame.replaceChildren(el("p", t("La pool ne répond pas.", "The pool is not responding."), { class: "chain-message", role: "status" }));
  } else if (!frame.querySelector(".chain-message")) {
    frame.append(el("p", t("La pool ne répond pas.", "The pool is not responding."), { class: "chain-message chain-error", role: "status" }));
  }
}

// Le tableau de bord des autres monnaies : ouvertes, ou en cours de synchronisation.
let coin = "BXL";
let others = null;
let solo = null;
const coinTab = (code) => [...$("coins").children].find((tab) => tab.dataset.coin === code);

// Au-delà du milliard, un nombre entier ne se lit plus.
function large(n) {
  if (n < 1e9) return number(n, n < 100 ? 2 : 0);
  const [size, unit] = n < 1e12 ? [1e9, t("milliards", "billion")] : [1e12, t("billions", "trillion")];
  return `${number(n / size, 2)} ${unit}`;
}

function showCoin() {
  $("board-bxl").hidden = coin !== "BXL";
  $("board-coin").hidden = coin === "BXL";
  for (const a of $("coins").children) a.toggleAttribute("aria-current", a.dataset.coin === coin);
  if (coin === "BXL") return;
  const name = coinTab(coin).title;
  $("coin-name").textContent = `${name} (${coin})`;
  const c = others?.find((o) => o.coin === coin);
  const live = c?.state === "open" || c?.state === "ready";
  $("coin-figures").hidden = !live;
  $("coin-progress").hidden = c?.state !== "syncing";
  if (!live) {
    const percent = c?.state === "syncing" ? number(Math.floor(c.progress * 1000) / 10, 1) : "";
    if (c?.state === "syncing") $("coin-progress").value = c.progress;
    $("coin-state").textContent = {
      syncing: t(
        `Bientôt sur la pool. Le nœud ${name} se synchronise : ${percent} %, bloc ${number(c?.height ?? 0)}.`,
        `Coming soon to the pool. The ${name} node is syncing: ${percent}%, block ${number(c?.height ?? 0)}.`,
      ),
      waiting: t(
        `Bientôt sur la pool. Le nœud ${name} se synchronisera après les monnaies précédentes.`,
        `Coming soon to the pool. The ${name} node will sync after the coins before it.`,
      ),
      down: t(`Le nœud ${name} ne répond pas pour le moment.`, `The ${name} node is not responding at the moment.`),
    }[c?.state] ?? (others ? t("Chiffres indisponibles pour le moment.", "Figures are unavailable at the moment.") : t("Chargement…", "Loading…"));
    return;
  }
  const open = c.state === "open";
  $("coin-state").textContent = `${t("Dernier bloc :", "Last block:")} ${when(c.blocks[0].time)}`
    + (open ? "" : t(". Nœud synchronisé, minage bientôt ouvert.", ". Node synced, mining opens soon."));
  showChain(c.blocks, "coin-rhythm");
  const facts = [[t("Bloc actuel", "Current block"), number(c.height)]];
  if (open) {
    facts.push([t("Difficulté", "Difficulty"), large(c.network.difficulty)]);
    if (c.network.hashrate) facts.push([t("Puissance du réseau, environ", "Network hashrate, roughly"), rate(c.network.hashrate)]);
  }
  facts.push([t("Temps moyen d'un bloc", "Average block time"), duration(c.spacing)]);
  if (open) facts.push([t("Récompense, hors frais", "Reward, without fees"), `${number(c.network.block_reward, 8)} ${coin}`]);
  showFacts("coin-facts", facts);
  showModes("coin-modes", modes[coin] ?? []);
  $("coin-pool").hidden = $("coin-mine").hidden = !open;
  if (!open) return;
  showFacts("coin-poolfacts", [
    [t("Mineurs connectés", "Connected miners"), number(c.pool.workers)],
    [t("Puissance, environ", "Hashrate, roughly"), rate(c.pool.hashrate)],
    [t("Blocs trouvés", "Blocks found"), number(c.pool.blocks_found)],
  ]);
  $("coin-link").textContent = t(`Miner ${name}`, `Mine ${name}`);
  $("coin-link").href = `#miner/${coin === "NMC" ? "BTC_NMC" : coin}`;
}

// Un bloc va au mineur qui l'a trouvé, ou se partage entre tous.
let modes = {};
function showModes(id, list) {
  const who = {
    SOLO: t("Celui qui trouve le bloc", "Whoever finds the block"),
    PPLNS: t("Tous, selon leurs derniers calculs", "Everyone, by their latest shares"),
    PROP: t("Tous, selon leurs calculs depuis le bloc précédent", "Everyone, by their shares since the last block"),
  };
  $(id).replaceChildren(...list.map((m) => {
    const open = m.state === "open";
    return row([
      m.scheme === "SOLO" ? "Solo" : m.scheme,
      el("span", open ? t("Ouvert", "Open") : t("Bientôt", "Coming soon"), { class: open ? "ready state" : "muted" }),
      open ? number(m.workers) : "–", open ? rate(m.hashrate) : "–", open ? number(m.blocks_found) : "–",
      who[m.scheme],
    ]);
  }));
  $(id).closest(".modes").hidden = !list.length;
}
function showBxlModes() {
  showModes("modes", solo ? [solo, ...(modes.BXL ?? [])] : []);
}

async function loadCoins() {
  try {
    const answer = await api("coins");
    others = answer.coins;
    modes = answer.modes ?? {};
  } catch {
    others = [];
    modes = {};
  }
  showCoin();
  showBxlModes();
}

function showBlocks(list, append) {
  if (list.length) tip = Math.max(tip, list[0].height);
  const rows = list.flatMap((b) => {
    const cpu = b.algorithm === "RandomX" ? [" ", el("small", "RandomX")] : [];
    const main = row([el("span", [blockLink(b.height), ...cpu]), when(b.time), coins(b.reward), stateBar(b.height), minerLink(b.miner)]);
    main.dataset.height = b.height;
    const lost = orphans.filter((o) => o.height === b.height);
    return [main, ...lost.map((o) => row([el("span", number(o.height), { title: o.hash }), "", coins(0), stateBar(o.height, true), ""]))];
  });
  if (append) $("blocks").append(...rows);
  else $("blocks").replaceChildren(...rows);
  if (list.length) oldest = list[list.length - 1].height;
  $("older").hidden = !oldest;
}

const txLink = (txid) => el("a", short(txid), { href: `#tx/${txid}`, title: txid });
const confirmationLabel = (record) => record.final
  ? el("span", number(record.confirmations) + t(" (définitif)", " (final)"), { class: "final" })
  : number(record.confirmations);

async function showTx(id) {
  const x = await api(`tx/${encodeURIComponent(id)}`);
  const waiting = x.confirmations === 0;
  const paid = x.outputs.filter((o) => o.value > 0);
  const lines = [
    line(t("Identifiant", "ID"), el("code", x.txid)),
    line(t("Type", "Type"), x.coinbase ? t("Récompense de minage", "Mining reward") : t("Envoi", "Transfer")),
    line("Confirmations", waiting ? t("En attente d'un bloc", "Waiting for a block") : confirmationLabel(x)),
  ];
  if (!waiting) lines.push(line(t("Bloc", "Block"), blockLink(x.height)), line(t("Heure", "Time"), when(x.time)));
  lines.push(line(t("Taille", "Size"), `${number(x.size)} ${t("octets", "bytes")}`));
  const more = (shown, all) => (all > shown ? [el("p", t(`Les ${shown} premières sur ${number(all)}.`, `First ${shown} of ${number(all)}.`))] : []);
  const parts = [
    el("p", el("a", t("Retour à l'accueil", "Back to home"), { href: "#" })),
    el("h2", "Transaction"),
    wide(el("table", lines)),
    el("h3", t("Reçu par", "Received by")),
    wide(el("table", paid.map((o) => row([minerLink(o.address), coins(o.value)])))),
    ...more(x.outputs.length, x.output_count),
  ];
  if (x.inputs.length) {
    parts.push(
      el("h3", t("Pièces dépensées, venues de", "Coins spent, coming from")),
      wide(el("table", x.inputs.map((i) => row([txLink(i.txid)])))),
      ...more(x.inputs.length, x.input_count),
    );
  }
  return parts;
}

async function showBlock(id) {
  const b = await api(`block/${encodeURIComponent(id)}`);
  tip = Math.max(tip, b.height + b.confirmations - 1);
  const nav = [el("a", t("Retour à l'accueil", "Back to home"), { href: "#" })];
  if (b.height > 0) nav.push(" ", el("a", t("Bloc précédent", "Previous block"), { href: `#bloc/${b.height - 1}` }));
  if (b.confirmations > 1) nav.push(" ", el("a", t("Bloc suivant", "Next block"), { href: `#bloc/${b.height + 1}` }));
  const txs = b.txs.map((tx) =>
    row([
      txLink(tx.txid),
      tx.coinbase ? t("Récompense", "Reward") : t("Envoi", "Transfer"),
      tx.outputs.filter((o) => o.value > 0).map((o) => el("div", [coins(o.value), t(" pour ", " to "), minerLink(o.address)])),
    ]),
  );
  const parts = [
    el("nav", nav, { class: "steps" }),
    el("h2", `${t("Bloc", "Block")} ${number(b.height)}`),
    wide(el("table", [
      line(t("Empreinte", "Hash"), el("code", b.hash)),
      line(t("Heure", "Time"), when(b.time)),
      line(t("Trouvé par", "Found by"), minerLink(b.miner)),
      line("Confirmations", confirmationLabel(b)),
      line(t("Récompense", "Reward"), [coins(b.reward), stateBar(b.height)]),
      line(t("Algorithme", "Algorithm"), b.algorithm),
      b.algorithm === "RandomX"
        ? line(t("Calculs par bloc", "Hashes per block"), number(Math.round(b.difficulty * 2 ** 32)))
        : line(t("Difficulté", "Difficulty"), number(b.difficulty)),
      line(t("Taille", "Size"), `${number(b.size)} ${t("octets", "bytes")}`),
    ])),
    el("h3", "Transactions"),
    wide(el("table", txs)),
  ];
  if (b.tx_count > b.txs.length) parts.push(el("p", t(`Les ${b.txs.length} premières sur ${number(b.tx_count)}.`, `First ${b.txs.length} of ${number(b.tx_count)}.`)));
  return parts;
}

async function showMiner(address) {
  const m = await api(`miner/${encodeURIComponent(address)}`);
  const parts = [
    el("p", el("a", t("Retour à l'accueil", "Back to home"), { href: "#" })),
    el("h2", t("Mineur", "Miner")),
    el("p", el("code", m.address)),
  ];
  const cpus = (m.randomx?.workers ?? []).map((w) => ({ ...w, name: `${w.name} (RandomX)` }));
  const workers = [...m.workers, ...cpus];
  if (!workers.length) {
    parts.push(el("p", t("Cette adresse n'a pas miné ici depuis le dernier démarrage de la pool.", "This address has not mined here since the pool last started.")));
    return parts;
  }
  const head = t(
    ["Machine", "État", "Puissance", "Parts acceptées", "Refusées", "Blocs", "Dernière part"],
    ["Machine", "Status", "Hashrate", "Accepted shares", "Rejected", "Blocks", "Last share"],
  );
  parts.push(
    el("p", `${t("Puissance, environ :", "Hashrate, roughly:")} ${rate(m.hashrate)}${cpus.length ? ` + ${rate(m.randomx.hashrate)} RandomX` : ""}`),
    wide(el("table", [
      el("thead", el("tr", head.map((h) => el("th", h, { scope: "col" })))),
      el("tbody", workers.map((w) =>
        row([
          w.name,
          w.online ? t("connecté", "online") : t("absent", "offline"),
          rate(w.hashrate),
          number(w.accepted),
          number(w.rejected),
          number(w.blocks),
          w.last_share === null ? t("aucune", "none") : t(`il y a ${number(w.last_share)} s`, `${number(w.last_share)} s ago`),
        ]),
      )),
    ])),
    el("p", t("Compté depuis le dernier démarrage de la pool.", "Counted since the pool last started."), { class: "soft" }),
  );
  return parts;
}

// Ce que les pools partagées ont payé à une adresse, et ce qu'elles lui doivent dans le prochain bloc.
let rewardsOf = "";
async function loadRewards() {
  const address = rewardsOf;
  if (!address) return $("rewards").replaceChildren();
  // L'API du mineur reconnaît les adresses BXL, même sans bloc ni paiement.
  if ($("rewards-miner").hidden && /^[a-z0-9]+$/i.test(address)) {
    api(`miner/${encodeURIComponent(address)}`).then(() => {
      if (address !== rewardsOf) return;
      $("rewards-miner").replaceChildren(el("a", t("Blocs et solde de cette adresse", "Blocks and balance of this address"), {
        href: `#mineur/${encodeURIComponent(address)}`,
      }));
      $("rewards-miner").hidden = false;
    }).catch(() => {});
  }
  let parts;
  try {
    const r = await fetch(`api/v1/rewards/${encodeURIComponent(address)}`);
    if (r.status === 404) throw new Error(t("Cette adresse n'est pas reconnue. Vérifiez-la, sans le nom de la machine.", "This address is not recognised. Check it, without the machine name."));
    if (!r.ok) throw new Error(t("La pool est occupée. Réessayez dans une minute.", "The pool is busy. Try again in a minute."));
    parts = showRewards(await r.json());
  } catch (e) {
    parts = [el("p", e instanceof TypeError ? t("La pool ne répond pas.", "The pool is not responding.") : e.message)];
  }
  // Une autre adresse a pu être demandée entre-temps.
  if (address === rewardsOf) $("rewards").replaceChildren(...parts);
}

function showRewards({ pools, unavailable }) {
  const parts = pools.flatMap((p) => {
    const money = (v) => `${number(v, 8)} ${p.coin}`;
    const facts = el("dl", [
      [t("Reçu, utilisable", "Received, spendable"), money(p.paid)],
      [t("Reçu, en maturation", "Received, maturing"), money(p.growing)],
      [t("Votre part du prochain bloc", "Your part of the next block"), `${number(p.share * 100, 2)} %`],
      [t("Si la pool trouvait un bloc maintenant", "If the pool found a block now"), money(p.next_payment)],
      [t("Machines connectées", "Connected machines"), number(p.workers)],
      [t("Puissance, environ", "Hashrate, roughly"), rate(p.hashrate)],
    ].map(([k, v]) => el("div", [el("dt", k), el("dd", v)])), { class: "facts" });
    const out = [el("h3", `${p.coin} · ${p.scheme}`), facts];
    if (!p.payments.length) {
      out.push(el("p", t("Pas encore de paiement : il faut que la pool trouve un bloc dans ce mode.", "No payment yet: the pool has to find a block in this mode."), { class: "muted" }));
      return out;
    }
    const head = t(["Bloc", "Heure", "Montant", "État"], ["Block", "Time", "Amount", "Status"]);
    out.push(wide(el("table", [
      el("thead", el("tr", head.map((h) => el("th", h, { scope: "col" })))),
      el("tbody", p.payments.map((b) => row([
        p.coin === "BXL" && b.state !== "lost" ? blockLink(b.height) : el("span", number(b.height), { title: b.hash }),
        when(b.time),
        money(b.amount),
        progressBar(b.confirmations, p.mature, b.state === "lost"),
      ]))),
    ])));
    if (p.count > p.payments.length) out.push(el("p", t(`Les ${p.payments.length} derniers paiements sur ${number(p.count)}.`, `Last ${p.payments.length} payments of ${number(p.count)}.`), { class: "muted" }));
    return out;
  });
  if (!pools.length && !unavailable.length) {
    parts.push(el("p", t("Cette adresse n'a rien miné en PPLNS ou en PROP. En solo, vos blocs sont dans « Blocs ».", "This address has not mined in PPLNS or PROP. For solo mining, see “Blocks”.")));
  }
  if (unavailable.length) parts.push(el("p", t(`Ne répond pas pour le moment : ${unavailable.join(", ")}.`, `Not responding at the moment: ${unavailable.join(", ")}.`), { class: "muted" }));
  if (pools.length) parts.push(el("p", t("Chaque bloc paie directement votre adresse. La pool ne garde pas votre argent.", "Each block pays your address directly. The pool never holds your money."), { class: "muted" }));
  return parts;
}

let turn = 0;
let shown = null;
let shownHash;
async function route() {
  const mine = ++turn;
  const hashChanged = shownHash !== location.hash;
  shownHash = location.hash;
  const [kind, encoded] = shownHash.slice(1).split("/");
  let id = "";
  try {
    id = decodeURIComponent(encoded || "");
  } catch {
    // Une adresse mal encodée ne bloque pas la navigation.
  }
  const pages = new Map([["bloc", showBlock], ["mineur", showMiner], ["tx", showTx]]);
  const page = pages.get(kind);
  const parts = [...$("home").querySelectorAll("section.part")];
  const view = page || parts.some((p) => p.id === kind) ? kind : "";
  $("landing").hidden = Boolean(view);
  root.classList.add("routed");
  $("home").hidden = !view || Boolean(page);
  $("detail").hidden = !page;
  const active = { bloc: "#blocs", tx: "#blocs", mineur: "#recompenses" }[view] ?? (view ? `#${view}` : "/#");
  for (const a of document.querySelectorAll(".nav a, .miners")) {
    if (a.getAttribute("href") === active) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  }
  if (view !== shown || page) scrollTo(0, 0);
  shown = view;
  rewardsOf = view === "recompenses" ? id : "";
  if (!page) {
    for (const p of parts) p.hidden = p.id !== view;
    if (view === "reseau") {
      coin = coinTab(id) ? id : "BXL";
      showCoin();
    }
    if (view === "miner") {
      const picker = $("mining-coin");
      const code = miningCode(id);
      if (hashChanged) picker.value = [...picker.options].some((o) => o.value === code) ? code : "BXL";
      showMining();
    }
    if (view === "swap" && !$("swap-app").hasAttribute("src")) $("swap-app").src = $("swap-app").dataset.src;
    if (view === "recompenses") {
      if (id) $("rewards-address").value = id;
      $("rewards-miner").hidden = true;
      $("rewards").replaceChildren(...(id ? [el("p", t("Chargement…", "Loading…"))] : []));
      loadRewards();
    }
    return;
  }
  $("detail").replaceChildren(el("p", t("Chargement…", "Loading…")));
  let detail;
  try {
    detail = await page(id || "");
  } catch (e) {
    detail = [el("p", el("a", t("Retour à l'accueil", "Back to home"), { href: "#" })), el("p", e.message)];
  }
  // Une autre page a pu être demandée entre-temps.
  if (mine === turn) $("detail").replaceChildren(...detail);
}

async function refresh() {
  loadCoins();
  if (rewardsOf) loadRewards();
  const status = loadStatus().catch(() => {
    $("state").textContent = t("La pool ne répond pas. Nouvel essai dans 20 secondes.", "The pool is not responding. Trying again in 20 seconds.");
  });
  try {
    const latest = await api("blocks");
    for (const id of ["home-rhythm", "rhythm"]) {
      $(id).querySelector(".chain-error")?.remove();
      showChain(latest, id);
    }
    await status;
    if (!paged) showBlocks(latest, false);
    // Pages plus anciennes déjà ouvertes : seules leurs barres avancent.
    else for (const r of $("blocks").querySelectorAll("tr[data-height]")) r.children[3].replaceChildren(stateBar(Number(r.dataset.height)));
  } catch {
    showChainError("home-rhythm");
    showChainError("rhythm");
    await status;
    $("state").textContent = t("La pool ne répond pas. Nouvel essai dans 20 secondes.", "The pool is not responding. Trying again in 20 seconds.");
  }
}

const dialog = $("search-dialog");
$("search-open").hidden = false;
$("search-open").addEventListener("click", () => dialog.showModal());
$("search-close").addEventListener("click", () => dialog.close());
dialog.addEventListener("click", (e) => {
  if (e.target !== dialog) return;
  const box = dialog.getBoundingClientRect();
  if (e.clientX < box.left || e.clientX >= box.right || e.clientY < box.top || e.clientY >= box.bottom) dialog.close();
});

async function search(w) {
  let kind = /^\d+$/.test(w) ? "bloc" : "mineur";
  // Une empreinte de bloc et un identifiant de transaction s'écrivent pareil.
  if (/^[0-9a-f]{64}$/i.test(w)) kind = await api(`tx/${w}`).then(() => "tx", () => "bloc");
  location.hash = `${kind}/${encodeURIComponent(w)}`;
}

for (const [form, field] of [["search", "wanted"], ["dialog-search", "dialog-wanted"]]) {
  $(form).addEventListener("submit", (e) => {
    e.preventDefault();
    const w = $(field).value.trim();
    if (!w) return;
    if (dialog.open) dialog.close();
    search(w);
  });
}

async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const field = el("textarea", [], { class: "copy-buffer", readonly: "" });
    const previous = document.activeElement;
    field.value = text;
    document.body.append(field);
    field.select();
    try {
      return document.execCommand("copy");
    } catch {
      return false;
    } finally {
      field.remove();
      previous?.focus();
    }
  }
}

let toastTimer;
document.addEventListener("click", async (e) => {
  const button = e.target.closest("[data-copy]");
  if (!button) return;
  const field = $(button.dataset.copy);
  const ok = await copyText(field.dataset.copyValue ?? field.textContent);
  const toast = $("toast");
  toast.replaceChildren();
  if (ok) toast.append(el("span", [], { class: "icon i-check", "aria-hidden": "true" }));
  toast.append(document.createTextNode(ok ? t("Copié", "Copied") : t("Copie impossible", "Could not copy")));
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => toast.replaceChildren(), 3000);
});
$("rewards-search").addEventListener("submit", (e) => {
  e.preventDefault();
  const address = $("rewards-address").value.trim().split(".")[0];
  if (address) location.hash = `recompenses/${encodeURIComponent(address)}`;
});
$("older").addEventListener("click", async () => {
  if (!oldest) return;
  paged = true;
  try {
    showBlocks(await api(`blocks/${oldest - 1}`), true);
  } catch {
    $("state").textContent = t("Impossible de charger ces blocs. Réessayez.", "Could not load those blocks. Try again.");
  }
});
addEventListener("hashchange", route);
addEventListener("lang", () => {
  paged = false;
  showLastBlock();
  showHomeCoins();
  for (const [frame, chain] of chains) drawChain(frame, chain);
  for (const message of document.querySelectorAll(".chain-error")) message.textContent = t("La pool ne répond pas.", "The pool is not responding.");
  route();
  refresh();
});
route();
refresh();
setInterval(() => document.hidden || refresh(), 20000);
setInterval(() => document.hidden || showLastBlock(), 10000);
