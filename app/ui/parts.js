// Pieces that every part of the window uses.
import { icon } from "./icons.js";
import { refer, referAll } from "./say.js";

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

const PRONOUNS = ["she/her", "he/him", "they/them", "it/its"];

/**
 * Something to type or pick. With `later`, it can be left for them to decide, and `later` is
 * whether it is. `changed` gets the words, or null, and `later`.
 */
export function pickOrType({ label, value, picks, later, changed }) {
  const own = box("input", { value: value ?? "", autocomplete: "off", maxLength: 60 });
  const chips = make("div", "chips");
  const set = (now) => {
    later &&= now;
    changed(own.value.trim() || null, later);
    draw();
  };
  const draw = () => {
    const chip = (name, on, act) => {
      const made = button("chip", () => {
        const at = [...chips.children].indexOf(made);
        act();
        chips.children[at].focus();
      }, name);
      made.setAttribute("aria-pressed", on);
      return made;
    };
    chips.replaceChildren(
      ...picks.map((one) => chip(one, own.value.trim() === one, () => {
        own.value = own.value.trim() === one ? "" : one;
        set(false);
      })),
      ...(later === undefined ? [] : [chip("Let them decide later", later, () => {
        own.value = "";
        later = !later;
        set(true);
      })]));
    chips.hidden = !chips.childElementCount;
  };
  own.addEventListener("input", () => set(false));
  draw();
  return [field(label, own), chips];
}

export const pronounFields = (pronouns, changed, later) =>
  pickOrType({ label: "Pronouns", value: pronouns, picks: PRONOUNS, later, changed });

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

/**
 * Models from `load`, with a way to name one that isn't listed. A typed name goes to `pick` as
 * it's typed, or when `save` is pressed if that's given as the words for a button.
 */
export function modelChoices({ load, chosen, pick, save }) {
  const place = make("div", "stack", make("p", "quiet waiting", "Looking for models"));
  const byName = (why) => {
    const input = box("input", { value: chosen ?? "", autocomplete: "off", spellcheck: false });
    const rows = [field("The model's exact name", input)];
    const use = () => pick({ id: input.value.trim() || null, name: input.value.trim() || undefined });
    if (save) rows.push(button("main", () => input.value.trim() && use(), save));
    else input.addEventListener("input", use);
    if (why) rows.unshift(make("p", "wrong", why));
    place.replaceChildren(...rows);
    if (!why) input.focus();
  };
  load().then((models) => {
    // Something chosen by name earlier still belongs in the list.
    const items = models.some((model) => model.id === chosen) || !chosen
      ? models : [{ id: chosen, name: chosen, about: "Chosen by name" }, ...models];
    if (!items.length) return byName("It doesn't list its models.");
    const draw = () => {
      const newer = items.filter((model) => !model.older);
      const older = items.filter((model) => model.older);
      const list = (some, label) => choices({
        items: some, chosen, label, grid: some.length <= 10,
        pick(model) {
          const moved = older.includes(model) !== older.some((one) => one.id === chosen);
          chosen = model.id;
          pick(model);
          // Two lists, one choice.
          if (moved && place.isConnected) draw();
        },
      });
      const fold = make("details", "fold", make("summary", "", icon("next"), `Older models (${older.length})`), list(older, "Older models"));
      fold.open = older.some((model) => model.id === chosen);
      place.replaceChildren(list(newer, "Model"), ...(older.length ? [fold] : []), button("link", () => byName(), "Use one that isn't listed"));
    };
    draw();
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
  let can_rewrite = heartbeat?.can_rewrite ?? false;
  let can_choose_next = heartbeat?.can_choose_next ?? false;
  const tell = () => changed(every && { every, message: message.value.trim() || "This time is yours.", can_rewrite, can_choose_next });
  const rewrite = toggle(refer("They can rewrite it"), "", can_rewrite, (on) => {
    can_rewrite = on;
    tell();
  });
  const chooseNext = toggle(refer("They choose when the next one is"), " ", can_choose_next, (on) => {
    can_choose_next = on;
    draw();
    tell();
  });
  message.addEventListener("input", tell);
  const chips = make("div", "chips");
  const number = box("input", { type: "number", min: 1, max: 999, value: 3 });
  const unit = box("select");
  unit.append(...Object.entries(UNITS).map(([id, name]) => new Option(name, id)));
  unit.value = "h";
  number.setAttribute("aria-label", "How many");
  unit.setAttribute("aria-label", "Minutes, hours or days");
  const own = make("div", "own", make("span", "", "Every"), number, unit);
  const said = field(refer("What it says to them"), message);
  const useOwn = () => {
    every = `${Math.max(1, Math.round(Number(number.value) || 1))}${unit.value}`;
    draw();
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
      chip("Custom", custom, () => {
        custom = true;
        every = `${number.value}${unit.value}`;
      }),
    );
    own.hidden = !custom;
    said.hidden = rewrite.hidden = chooseNext.hidden = !every;
    if (every) chooseNext.querySelector("small").textContent = refer(`If they don't, it's ${sayTime(every)}.`);
  };
  draw();
  return make("div", "stack", chips, own, said, rewrite, chooseNext);
}

const REACHES = [
  { id: "container", icon: "box", name: "In a container", about: "Commands only reach the folders you add, and the internet." },
  { id: "everything", icon: "loose", name: "Let them loose", about: "Anything you can touch, they can." },
  { id: "trust", icon: "trust", name: "Just trust", about: "They're told to stay in the folders you add. A command could still leave." },
];

/** What holds them in, folders, commands, and whether to ask. `changed` gets the whole thing. */
export function accessFields(access, changed, problem, { kind, privateRecord }) {
  const now = { ...access, folders: [...access.folders] };
  const reach = make("div");
  const list = make("ul", "folders");
  const own = make("p", "quiet", "Antigravity has tools of its own, which this doesn't hold back.");
  own.hidden = kind !== "antigravity";
  const record = make("p", "quiet", refer("A command could read their private record."));
  const set = (more) => {
    Object.assign(now, more);
    draw();
    changed(now);
  };
  const add = button("add", async () => {
    try {
      const more = (await window.__TAURI__.dialog.open({ directory: true, multiple: true })) ?? [];
      set({ folders: [...now.folders, ...more.filter((folder) => !now.folders.includes(folder))] });
    } catch (error) {
      problem(error);
    }
  }, icon("folderPlus"), "Add a folder");
  const shell = toggle("Run commands", "", now.shell, (on) => set({ shell: on }));
  const projects = make("div");
  let hasProjects = false;
  const drawProjects = () => {
    const about = !hasProjects ? "Needs the Projects tab. It's in the settings menu."
      : `Start and steer Claude Code and Codex sessions there. Those go by each project's own permissions${now.reach === "container" ? " and run outside the container" : ""}.`;
    const made = toggle("Use your projects", about, now.projects, (on) => set({ projects: on }));
    made.querySelector("input").disabled = !hasProjects && !now.projects;
    const focused = projects.contains(document.activeElement);
    projects.replaceChildren(made);
    if (focused) made.querySelector("input").focus();
  };
  invoke("overview").then((all) => {
    hasProjects = Boolean(all.projects);
    drawProjects();
  }, problem);
  const chips = make("div", "chips");
  chips.setAttribute("role", "group");
  chips.setAttribute("aria-label", "Ask me first");
  const aboutAsking = make("small");
  const askFirst = make("div", "field", make("span", "", "Ask me first"), chips, aboutAsking);
  const ASKS = {
    never: ["Never", ""],
    ...(kind !== "antigravity" && { risky: ["Risky ones", `${kind === "claude" ? "Claude Code's own check" : "A copy of the model"} reads each change or command first. It can miss things.`] }),
    always: ["Always", "Before each change or command."],
  };
  const draw = () => {
    list.replaceChildren(...now.folders.map((folder) => {
      const name = folder.split(/[\\/]/).filter(Boolean).at(-1) ?? folder;
      return make("li", "", icon("folder"), make("span", "", make("b", "", name), make("small", "", folder)),
        iconButton("close", `Take away ${folder}`, () => set({ folders: now.folders.filter((one) => one !== folder) })));
    }));
    record.hidden = !privateRecord || !now.shell || now.reach === "container";
    list.hidden = add.hidden = now.reach === "everything";
    const focused = [...chips.children].indexOf(document.activeElement);
    chips.replaceChildren(...Object.entries(ASKS).map(([id, [name]]) => {
      const chip = button("chip", () => set({ ask: id }), name);
      chip.setAttribute("aria-pressed", now.ask === id);
      return chip;
    }));
    chips.children[focused]?.focus();
    drawProjects();
    aboutAsking.textContent = ASKS[now.ask]?.[1] ?? "";
    askFirst.hidden = !now.folders.length && !now.shell && now.reach !== "everything";
  };
  const drawReach = (program) => reach.replaceChildren(choices({
    items: referAll(REACHES).map((item) => ({ ...item, state: item.id === "container" && program === null ? "Needs Podman or Docker" : "" })),
    chosen: now.reach, label: refer("What holds them in"), pick: (item) => set({ reach: item.id }),
  }));
  drawReach();
  invoke("container_program").then(drawReach, problem);
  draw();
  const always = make("small", "", refer("They always have a folder of their own, for what they make."));
  return make("div", "stack", reach, own, make("div", "stack", list, add, always), shell, record, projects, askFirst);
}

/** What an agent can touch, in a few words, and whether they ask first. */
export function sayAccess({ reach, folders, shell, projects, ask }) {
  const count = folders.length && (folders.length === 1 ? "1 folder" : `${folders.length} folders`);
  const commands = shell && { container: "commands in a container", everything: "commands", trust: "commands, on trust" }[reach];
  const parts = [reach === "everything" ? "Everything" : count, commands, projects && "your projects"].filter(Boolean);
  if (!parts.length) return [refer("Only their own folder"), ""];
  const said = parts.length > 2 ? `${parts.slice(0, -1).join(", ")} and ${parts.at(-1)}` : parts.join(" and ");
  return [said[0].toUpperCase() + said.slice(1), { never: "Doesn't ask first", risky: "Asks about risky ones", always: "Asks you first" }[ask]];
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

const PICTURES = [{ name: "Pictures", extensions: ["png", "jpg", "jpeg", "webp", "gif"] }];

/** Buttons to choose a picture or take it away. `changed` gets the file, or null. */
export function pictureFields(has, changed, problem) {
  const place = make("div", "pictures");
  const set = async (file) => {
    try {
      await changed(file);
      has = Boolean(file);
      draw();
    } catch (error) {
      problem(error);
    }
  };
  const choose = async () => {
    const file = await window.__TAURI__.dialog.open({ filters: PICTURES }).catch(problem);
    if (file) await set(file);
  };
  const draw = () => place.replaceChildren(
    button("quiet-button", choose, icon("image"), has ? "Choose another picture" : "Choose a picture"),
    ...(has ? [button("link", () => set(null), "Take it away")] : []));
  draw();
  return place;
}

/** The chameleon, in whatever colour the theme is. */
export function mark() {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" class="chameleon" aria-hidden="true">
    <path d="M360 141C347 136 310 116 283 112C257 108 230 110 205 116C180 123 157 135 137 150C118 166 102 186 91 207C80 228 74 251 72 274C71 297 75 320 82 341C90 362 102 380 117 395C132 410 150 422 169 429C188 437 208 440 227 439C247 438 265 433 282 425C298 417 313 405 324 391C335 378 343 362 348 346C352 329 353 313 350 297C348 281 342 266 334 254C325 241 315 231 303 223C291 215 277 210 264 208C251 206 237 208 225 211C213 214 202 221 193 228C184 236 178 245 173 255C168 265 166 275 166 285C166 296 168 305 172 314C176 322 181 329 188 335C194 341 202 344 209 346C216 349 224 349 231 347C237 346 244 343 249 340C254 336 258 329 260 327A12 12 0 0 0 244 309C243 310 242 313 241 315C239 316 237 318 234 318C231 319 228 320 225 319C222 318 219 317 216 315C213 313 210 310 208 306C206 302 205 298 205 294C205 289 205 284 207 279C209 275 212 270 216 267C220 263 225 260 231 258C237 256 243 256 249 256C256 257 262 259 268 263C274 266 279 271 284 277C288 284 291 291 292 298C294 306 294 315 291 323C289 331 286 339 280 346C275 353 268 359 259 363C251 367 241 370 231 371C222 371 211 370 202 366C192 363 182 357 175 349C167 341 160 332 156 321C152 310 150 299 150 287C151 274 154 262 160 251C165 240 173 229 184 221C194 212 206 206 219 202C233 198 247 197 262 199C276 201 296 211 304 213Z"/><path d="M150 160L159 136C204 115 238 80 250 28C306 44 344 74 378 108C418 140 466 152 474 186C480 222 440 248 388 246C352 246 330 236 312 220Z"/>
    <path class="mouth" d="M470 194C440 210 410 212 380 202"/>
    <circle class="cut" cx="334" cy="146" r="42"/><circle cx="334" cy="146" r="30"/><circle class="cut" cx="342" cy="144" r="14"/></svg>`;
  return document.importNode(new DOMParser().parseFromString(svg, "image/svg+xml").documentElement, true);
}
