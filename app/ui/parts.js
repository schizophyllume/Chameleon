// Pieces that every part of the window uses.
import { icon } from "./icons.js";

export const { invoke } = window.__TAURI__.core;

export const make = (tag, className, ...children) => {
  const made = document.createElement(tag);
  if (className) made.className = className;
  made.append(...children);
  return made;
};

/** An element with properties, such as an input. */
export const box = (tag, more = {}) => Object.assign(document.createElement(tag), more);

export function button(className, act, ...children) {
  const made = make("button", className, ...children);
  made.type = "button";
  made.addEventListener("click", act);
  return made;
}

/** A button that's only an icon. `label` is for its tooltip and for screen readers. */
export function iconButton(name, label, act) {
  const made = button("icon-button", act, icon(name));
  made.title = label;
  made.setAttribute("aria-label", label);
  return made;
}

/** A labelled input, with an optional hint under it. */
export const field = (label, input, hint) =>
  make("label", "field", make("span", "", label), input, ...(hint ? [make("small", "", hint)] : []));

/** An on/off switch. `changed` gets whether it's on. */
export function toggle(title, about, on, changed) {
  const input = box("input", { type: "checkbox", checked: on });
  input.setAttribute("role", "switch");
  input.addEventListener("change", () => changed(input.checked, input));
  return make("label", "toggle", make("span", "", title, ...(about ? [make("small", "", about)] : [])), input);
}

/**
 * One choice from a list. Items have `id`, `name`, and maybe `about`, `icon` and `state`.
 * Long lists get a search box.
 */
export function choices({ items, chosen, pick, label, grid }) {
  const list = make("div", grid ? "choices grid" : "choices");
  list.setAttribute("role", "radiogroup");
  list.setAttribute("aria-label", label);
  const search = items.length > 10 && box("input", { type: "search", placeholder: `Search ${items.length} choices` });
  let now = chosen;
  const draw = () => {
    const wanted = search ? search.value.toLowerCase().split(/\s+/).filter(Boolean) : [];
    const matches = (item) => wanted.every((word) => `${item.name} ${item.id} ${item.about}`.toLowerCase().includes(word));
    // Hundreds of rows at once are slow, and nobody scrolls that far.
    const shown = items.filter(matches).slice(0, 60);
    list.replaceChildren(...shown.map((item) => {
      const row = button("choice", () => {
        now = item.id;
        draw();
        list.querySelector('[aria-checked="true"]')?.focus();
        pick(item);
      });
      if (item.icon) row.append(make("span", "badge", icon(item.icon)));
      const words = make("span", "", make("b", "", item.name));
      if (item.about) words.append(make("small", "", item.about));
      if (item.state) words.append(make("small", "state", item.state));
      row.append(words, make("span", "mark", icon("check")));
      row.setAttribute("role", "radio");
      row.setAttribute("aria-checked", item.id === now);
      return row;
    }));
    if (!shown.length) list.append(make("p", "quiet", "Nothing matches that."));
  };
  list.addEventListener("keydown", (event) => {
    const step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[event.key];
    if (!step) return;
    event.preventDefault();
    const rows = [...list.children];
    rows.at((rows.indexOf(document.activeElement) + step) % rows.length)?.focus();
  });
  search && search.addEventListener("input", draw);
  draw();
  return search ? make("div", "", make("div", "search", icon("search"), search), list) : list;
}

/** Models from `load`, with a way to name one that isn't listed. */
export function modelChoices({ load, chosen, pick }) {
  const place = make("div", "", make("p", "quiet waiting", "Looking for models"));
  const byName = (why) => {
    const input = box("input", { value: chosen ?? "", autocomplete: "off", spellcheck: false });
    input.addEventListener("change", () => input.value.trim() && pick({ id: input.value.trim(), name: input.value.trim() }));
    const rows = [field("The model's exact name", input)];
    if (why) rows.unshift(make("p", "wrong", why));
    place.replaceChildren(...rows);
    if (!why) input.focus();
  };
  load().then((models) => {
    // Something chosen by name earlier still belongs in the list.
    const items = models.some((model) => model.id === chosen) || !chosen
      ? models : [{ id: chosen, name: chosen, about: "Chosen by name" }, ...models];
    if (!items.length) return byName("It doesn't list its models, so this one has to be typed.");
    place.replaceChildren(
      choices({ items, chosen, pick, label: "Model" }),
      button("link", () => byName(), "Use one that isn't listed"),
    );
  }, (error) => byName(`Couldn't get the list: ${error}`));
  return place;
}

const TIMES = { "30m": "30 minutes", "1h": "1 hour", "2h": "2 hours", "6h": "6 hours", "1d": "1 day" };
const UNITS = { m: "minutes", h: "hours", d: "days" };
export function sayTime(every) {
  const [, number, unit] = every.match(/^(\d+)(\w)$/) ?? [];
  return TIMES[every] ?? (unit ? `${number} ${UNITS[unit]}` : every);
}

/** How often and what it says. `changed` gets a heartbeat, or null for never. */
export function heartbeatFields(heartbeat, changed) {
  let every = heartbeat?.every ?? null;
  const message = box("textarea", { rows: 3, value: heartbeat?.message ?? "This time is yours." });
  const tell = () => changed(every && { every, message: message.value.trim() || "This time is yours." });
  message.addEventListener("input", tell);
  const chips = make("div", "chips");
  const number = box("input", { type: "number", min: 1, max: 999, value: 3 });
  const unit = box("select");
  unit.append(...Object.entries(UNITS).map(([id, name]) => new Option(name, id)));
  unit.value = "h";
  number.setAttribute("aria-label", "How many");
  unit.setAttribute("aria-label", "Minutes, hours or days");
  const own = make("div", "own", make("span", "", "Every"), number, unit);
  const said = field("What it says to them", message);
  const useOwn = () => {
    every = `${Math.max(1, Math.round(Number(number.value) || 1))}${unit.value}`;
    tell();
  };
  number.addEventListener("input", useOwn);
  unit.addEventListener("change", useOwn);
  let custom = Boolean(every && !TIMES[every]);
  if (custom) [number.value, unit.value] = [every.slice(0, -1), every.slice(-1)];
  const draw = () => {
    const chip = (name, on, act) => {
      const made = button("chip", () => {
        act();
        draw();
        tell();
        chips.querySelector('[aria-pressed="true"]')?.focus();
      }, name);
      made.setAttribute("aria-pressed", on);
      return made;
    };
    chips.replaceChildren(
      chip("Never", !every, () => ([every, custom] = [null, false])),
      ...Object.entries(TIMES).map(([id, name]) => chip(name, every === id && !custom, () => ([every, custom] = [id, false]))),
      chip("Something else", custom, () => {
        custom = true;
        every = `${number.value}${unit.value}`;
      }),
    );
    own.hidden = !custom;
    said.hidden = !every;
  };
  draw();
  return make("div", "stack", chips, own, said);
}

/** Folders, commands, and whether to ask. `changed` gets the whole thing. */
export function accessFields(access, changed, problem) {
  const now = { folders: [...access.folders], shell: access.shell, ask: access.ask };
  const list = make("ul", "folders");
  const askFirst = toggle("Ask me first", "You see each change or command, and can say no.", now.ask, (on) => {
    now.ask = on;
    changed(now);
  });
  const draw = () => {
    list.replaceChildren(...now.folders.map((folder, at) => {
      const name = folder.split(/[\\/]/).filter(Boolean).at(-1) ?? folder;
      return make("li", "", icon("folder"), make("span", "", make("b", "", name), make("small", "", folder)),
        iconButton("close", `Take away ${folder}`, () => {
          now.folders.splice(at, 1);
          draw();
          changed(now);
        }));
    }));
    askFirst.hidden = !now.folders.length && !now.shell;
  };
  const add = button("add", async () => {
    try {
      const more = (await window.__TAURI__.dialog.open({ directory: true, multiple: true })) ?? [];
      now.folders.push(...more.filter((folder) => !now.folders.includes(folder)));
      draw();
      changed(now);
    } catch (error) {
      problem(error);
    }
  }, icon("folderPlus"), "Add a folder");
  const shell = toggle("Run commands", "A command can reach everything you can, not just those folders.", now.shell, (on) => {
    now.shell = on;
    draw();
    changed(now);
  });
  draw();
  return make("div", "stack", list, add, shell, askFirst);
}

/** An agent's picture, or their first letter in a colour of their own. */
export function face(name, picture) {
  const made = make("span", "face", picture ? "" : ([...name.trim()][0]?.toUpperCase() ?? ""));
  if (picture) made.style.backgroundImage = `url("${picture}")`;
  else if (!name.trim()) made.append(icon("person"));
  let turn = 0;
  for (const letter of name) turn = (turn * 31 + letter.codePointAt(0)) % 360;
  made.style.setProperty("--turn", turn);
  return made;
}

/** The chameleon, in whatever colour the theme is. */
export function mark() {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" class="chameleon" aria-hidden="true">
    <path d="M104 268c0-92 74-158 168-158 86 0 148 62 148 142 0 72-54 126-124 126-56 0-98-42-98-94 0-44 34-76 74-76 34 0 58 24 58 54 0 24-18 42-40 42"/>
    <circle cx="104" cy="268" r="50"/><circle class="eye" cx="100" cy="262" r="26"/><circle class="pupil" cx="100" cy="262" r="11"/></svg>`;
  return document.importNode(new DOMParser().parseFromString(svg, "image/svg+xml").documentElement, true);
}
