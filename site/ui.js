"use strict";
// Langue et thème, retenus dans ce navigateur. Chargé avant la page pour éviter un clignotement.
const root = document.documentElement;
const saved = (key) => {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
};
const save = (key, value) => {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Stockage refusé : le choix vaut pour cette visite.
  }
};

root.lang = saved("lang") || (navigator.language.toLowerCase().startsWith("fr") ? "fr" : "en");
if (saved("theme")) root.dataset.theme = saved("theme");

const t = (fr, en) => (root.lang === "fr" ? fr : en);
const isDark = () =>
  root.dataset.theme ? root.dataset.theme === "dark" : matchMedia("(prefers-color-scheme: dark)").matches;

addEventListener("DOMContentLoaded", () => {
  const theme = document.getElementById("theme");
  const lang = document.getElementById("lang");
  const label = () => {
    theme.textContent = isDark() ? t("Thème clair", "Light theme") : t("Thème sombre", "Dark theme");
    lang.textContent = t("English", "Français");
    lang.lang = "";
    document.title = t(document.body.dataset.fr, document.body.dataset.en);
  };
  theme.addEventListener("click", () => {
    root.dataset.theme = isDark() ? "light" : "dark";
    save("theme", root.dataset.theme);
    label();
  });
  lang.addEventListener("click", () => {
    root.lang = t("en", "fr");
    save("lang", root.lang);
    label();
    dispatchEvent(new Event("lang"));
  });
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", label);
  label();
});
