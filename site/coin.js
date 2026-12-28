"use strict";
// Les chiffres de l'offre, lus dans l'API publique : la page et l'API disent toujours la même chose.
let supply = null;
let failed = false;

function showSupply() {
  const at = document.getElementById("counted");
  if (failed) at.textContent = t("Chiffres indisponibles pour l'instant. Réessayez dans une minute.", "Figures unavailable right now. Try again in a minute.");
  if (!supply) return;
  const locale = t("fr-FR", "en-GB");
  for (const name of ["circulating", "total", "max"]) {
    const amount = Number(supply[`${name}_supply`]);
    document.getElementById(name).textContent = `${amount.toLocaleString(locale, { maximumFractionDigits: 2 })} BXL`;
  }
  const block = supply.height.toLocaleString(locale);
  const time = new Date(supply.updated_at).toLocaleString(locale);
  at.textContent = t(`Compté au bloc ${block}, le ${time}.`, `Counted at block ${block}, ${time}.`);
}

fetch("/api/v1/supply")
  .then((r) => (r.ok ? r.json() : Promise.reject()))
  .then((s) => (supply = s))
  .catch(() => (failed = true))
  .finally(showSupply);
addEventListener("lang", showSupply);
