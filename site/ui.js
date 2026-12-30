"use strict";
// Chargé avant la page pour appliquer la langue dès l'affichage.
const root = document.documentElement;
root.classList.add("js");
try {
  if (localStorage.getItem("lang") === "fr") root.lang = "fr";
} catch {
  // Le stockage peut être refusé.
}

const t = (fr, en) => (root.lang === "fr" ? fr : en);

addEventListener("DOMContentLoaded", () => {
  const lang = document.getElementById("lang");
  const labels = [...document.querySelectorAll("[data-label-fr]")].map((e) => [e, e.getAttribute("aria-label")]);
  const label = () => {
    lang.textContent = t("EN", "FR");
    lang.setAttribute("aria-label", t("Switch to English", "Afficher en français"));
    for (const [e, en] of labels) e.setAttribute("aria-label", t(e.dataset.labelFr, en));
    document.title = t(document.body.dataset.fr, document.body.dataset.en);
  };
  lang.hidden = false;
  lang.addEventListener("click", () => {
    root.lang = t("en", "fr");
    try {
      localStorage.setItem("lang", root.lang);
    } catch {
      // Le choix vaut pour cette visite.
    }
    label();
    dispatchEvent(new Event("lang"));
  });
  label();

  const menu = document.getElementById("menu");
  const nav = document.getElementById("navigation");
  const closeMenu = () => {
    nav.classList.remove("open");
    menu.setAttribute("aria-expanded", "false");
  };
  menu.closest("header").classList.add("menu-ready");
  menu.hidden = false;
  menu.addEventListener("click", () => {
    menu.setAttribute("aria-expanded", String(nav.classList.toggle("open")));
  });
  nav.addEventListener("click", (e) => {
    if (!e.target.closest("a") || !nav.classList.contains("open")) return;
    closeMenu();
    if (menu.getClientRects().length) menu.focus();
  });
  addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || !nav.classList.contains("open") || document.querySelector("dialog[open]")) return;
    closeMenu();
    if (menu.getClientRects().length) menu.focus();
  });
  matchMedia("(max-width: 72rem)").addEventListener("change", closeMenu);
});
