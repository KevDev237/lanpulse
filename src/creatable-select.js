"use strict";

/**
 * FR — Liste de choix qui se termine par un champ de saisie et un bouton Enregistrer pour
 *      créer une nouvelle entrée. Attributs : `value`, `options` (JSON `[{value, label}]`),
 *      `placeholder`, `new-placeholder`, `empty-label` (première ligne, sans valeur).
 *      Émet `lp-select` avec `detail = { value, label, isNew }`. La création elle-même
 *      revient à la page, qui connaît la ressource concernée.
 * EN — Select list ending with a text field and a Save button to create a new entry.
 *      Attributes: `value`, `options` (JSON `[{value, label}]`), `placeholder`,
 *      `new-placeholder`, `empty-label` (first row, without value). Emits `lp-select`
 *      with `detail = { value, label, isNew }`. Creation itself is left to the page,
 *      which knows the resource involved.
 */
class CreatableSelect extends HTMLElement {
  static instances = 0;

  /**
   * FR — Vrai quand une liste est ouverte : la page ne doit pas se redessiner sous l'utilisateur.
   * EN — True while a list is open: the page must not redraw under the user.
   */
  static isOpen() {
    return !!document.querySelector(".cs-panel");
  }

  connectedCallback() {
    if (this.trigger) return;
    this.listId = `cs-list-${++CreatableSelect.instances}`;
    this.trigger = document.createElement("button");
    this.trigger.type = "button";
    this.trigger.className = "cs-trigger";
    this.trigger.setAttribute("aria-haspopup", "listbox");
    this.trigger.setAttribute("aria-expanded", "false");
    this.trigger.addEventListener("click", () => (this.panel ? this.close() : this.open()));
    this.trigger.addEventListener("keydown", (e) => {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); this.open(); }
    });
    this.append(this.trigger);
    this.refreshLabel();
  }

  disconnectedCallback() {
    this.close(false);
  }

  get options() {
    try { return JSON.parse(this.getAttribute("options") || "[]"); }
    catch { return []; }
  }

  get value() {
    return this.getAttribute("value") ?? "";
  }

  set value(next) {
    this.setAttribute("value", next ?? "");
    this.refreshLabel();
  }

  /**
   * FR — Lignes affichées, précédées de la ligne vide si elle existe.
   * EN — Displayed rows, preceded by the empty row when there is one.
   */
  rows() {
    const empty = this.getAttribute("empty-label");
    return [...(empty ? [{ value: "", label: empty }] : []), ...this.options];
  }

  refreshLabel() {
    if (!this.trigger) return;
    const current = this.rows().find((row) => String(row.value) === this.value);
    const label = current?.label || (this.value || this.getAttribute("placeholder") || "Choisir");
    this.trigger.textContent = "";
    const text = document.createElement("span");
    text.className = "cs-label";
    text.textContent = label;
    this.trigger.append(text);
  }

  open() {
    this.panel = document.createElement("div");
    this.panel.className = "cs-panel";

    const list = document.createElement("ul");
    list.id = this.listId;
    list.setAttribute("role", "listbox");
    this.rows().forEach((row) => {
      const item = document.createElement("li");
      item.setAttribute("role", "option");
      item.tabIndex = -1;
      item.textContent = row.label;
      item.setAttribute("aria-selected", String(String(row.value) === this.value));
      item.addEventListener("click", () => this.choose(String(row.value), row.label, false));
      list.append(item);
    });
    list.addEventListener("keydown", (e) => this.onListKey(e));

    const form = document.createElement("form");
    form.className = "cs-new";
    const input = document.createElement("input");
    input.maxLength = 60;
    input.placeholder = this.getAttribute("new-placeholder") || "Nouveau…";
    input.setAttribute("aria-label", input.placeholder);
    const save = document.createElement("button");
    save.type = "submit";
    save.className = "primary";
    save.textContent = "Enregistrer";
    form.append(input, save);
    form.addEventListener("submit", (e) => {
      e.preventDefault();
      e.stopPropagation();
      const name = input.value.trim();
      if (name) this.choose(name, name, true);
      else input.focus();
    });

    this.panel.append(list, form);
    this.panel.addEventListener("keydown", (e) => {
      if (e.key === "Escape") { e.stopPropagation(); this.close(); }
    });
    document.body.append(this.panel);
    this.place();
    this.trigger.setAttribute("aria-expanded", "true");
    (list.querySelector('[aria-selected="true"]') || list.firstElementChild || input).focus();

    this.onOutside = (e) => {
      if (!this.panel?.contains(e.target) && !this.contains(e.target)) this.close(false);
    };
    this.onViewport = (e) => {
      if (!this.panel?.contains(e.target)) this.close(false);
    };
    document.addEventListener("mousedown", this.onOutside);
    window.addEventListener("resize", this.onViewport);
    document.addEventListener("scroll", this.onViewport, true);
  }

  /**
   * FR — Place la liste sous le bouton, ou au-dessus s'il n'y a pas la hauteur nécessaire.
   * EN — Places the list below the button, or above it when the height is missing.
   */
  place() {
    const box = this.trigger.getBoundingClientRect();
    const width = Math.max(box.width, 260);
    const height = this.panel.offsetHeight;
    const below = box.bottom + 6 + height <= window.innerHeight;
    this.panel.style.width = `${width}px`;
    this.panel.style.left = `${Math.min(box.left, window.innerWidth - width - 12)}px`;
    this.panel.style.top = `${below ? box.bottom + 6 : Math.max(8, box.top - height - 6)}px`;
  }

  onListKey(e) {
    const items = [...e.currentTarget.children];
    const index = items.indexOf(document.activeElement);
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const step = e.key === "ArrowDown" ? 1 : -1;
      items[(index + step + items.length) % items.length]?.focus();
    } else if ((e.key === "Enter" || e.key === " ") && index >= 0) {
      e.preventDefault();
      items[index].click();
    }
  }

  choose(value, label, isNew) {
    if (!isNew) this.value = value;
    this.close();
    this.dispatchEvent(new CustomEvent("lp-select", { bubbles: true, detail: { value, label, isNew } }));
  }

  close(restoreFocus = true) {
    if (!this.panel) return;
    this.panel.remove();
    this.panel = null;
    this.trigger.setAttribute("aria-expanded", "false");
    document.removeEventListener("mousedown", this.onOutside);
    window.removeEventListener("resize", this.onViewport);
    document.removeEventListener("scroll", this.onViewport, true);
    if (restoreFocus) this.trigger.focus();
  }
}

customElements.define("lp-creatable-select", CreatableSelect);
