// Turning add-ons and skills on, finding more, and filling in what an add-on needs.
import { isOff } from "./extras.js";
import { icon } from "./icons.js";
import { box, button, iconButton, invoke, make, toggle } from "./parts.js";
import { closePopUp, popUp } from "./popup.js";
import { channelsField, peopleField, pickField } from "./reach.js";
import { refer, say } from "./say.js";

const { Channel } = window.__TAURI__.core;

/** It isn't held in by a container, so say what's about to run. The official ones are Chameleon itself. */
const runs = ({ official, commands = [] }) =>
  official || !commands.length ? [] : [make("small", "runs", `Runs as you: ${commands.join(", ")}`)];

/**
 * Which add-ons and skills are on. `changed` gets everything in `chosen` that this can change, and
 * `names` by ID. `more` goes at the end.
 */
export function extraFields(chosen, changed, problem, ...more) {
  const now = {
    addons: [...chosen.addons], skills: [...chosen.skills], wake: [...chosen.wake], names: {},
    addon_settings: { ...chosen.addon_settings }, form: chosen.form ?? crypto.randomUUID(),
  };
  const place = make("div", "stack");
  let found = { addons: [], skills: [] };
  const turn = (kind, id, on) => {
    now[kind] = now[kind].filter((one) => one !== id);
    if (on) now[kind].push(id);
    changed({ ...now });
  };
  /** `back` is where its back arrow goes, if it wasn't opened by itself. */
  const setUp = (addon, back) => popUp(addon.name, back, ...addonForm(addon, now, chosen.id, () => {
    closePopUp();
    turn("addons", addon.id, true);
    list();
  }));
  const add = button("quiet-button", async () => {
    try {
      const folder = await window.__TAURI__.dialog.open({ directory: true });
      if (!folder) return;
      await invoke("add_extra", { folder });
      problem("");
      await look();
    } catch (error) {
      problem(error);
    }
  }, icon("folderPlus"), "Add from a folder");

  const row = (kind, one) => {
    const { id, name = id, about, settings = [], problem: broken } = one;
    if (broken) return make("p", "wrong", `${name}: ${broken}`);
    const made = toggle(name, say(about), now[kind].includes(id), (on, input) => {
      if (!on || !settings.length) return turn(kind, id, on);
      input.checked = false;
      setUp(one);
    });
    made.firstChild.append(...runs(one));
    return settings.length ? make("div", "with-more", made, iconButton("settings", `Set up ${name}`, () => setUp(one))) : made;
  };
  function list() {
    // The rest of the official ones are under Browse.
    const addons = found.addons.filter((addon) => !addon.official || now.addons.includes(addon.id));
    place.replaceChildren(
      make("div", "kinds",
        make("b", "", "Add-on"), make("span", "", refer("A small program that gives them something new: tools (an MCP server), messages from somewhere like Discord, or another kind of memory.")),
        make("b", "", "Skill"), make("span", "", refer("Written instructions they read when a job calls for it."))),
      ...(addons.length ? [make("h3", "", "Add-ons"), ...addons.map((addon) => row("addons", addon))] : []),
      ...(found.skills.length ? [make("h3", "", "Skills"), ...found.skills.map((skill) => row("skills", skill))] : []),
      make("div", "chips", button("main", browse, icon("search"), "Browse add-ons"), add),
      ...more);
  }
  function browse() {
    popUp("Browse add-ons", null, make("small", "", "These come with Chameleon, and run as you."),
      ...found.addons.filter((addon) => addon.official).map((addon) => {
        const on = now.addons.includes(addon.id);
        const act = () => {
          if (addon.settings.length) return setUp(addon, browse);
          turn("addons", addon.id, true);
          list();
          browse();
        };
        return make("div", "found", make("span", "badge", icon(ICONS[addon.id] ?? "addon")),
          make("div", "", make("b", "", addon.name), make("small", "", say(addon.about))),
          on ? make("span", "is-on", icon("check"), "On") : button("quiet-button", act, icon("plus"), "Add"));
      }));
  }
  const look = () => invoke("extras").then((extras) => {
    found = extras;
    for (const { id, name } of extras.addons) now.names[id] = name;
    list();
  }, problem);
  look();
  return place;
}

const ICONS = { discord: "chat", x: "words", network: "server" };

/** How many times a form has been checked. Only the latest counts. */
let checks = 0;

/** Copies something, and says so on the button. */
function copyButton(text, label) {
  const words = make("span", "", label);
  return button("quiet-button", async () => {
    await navigator.clipboard.writeText(text);
    words.textContent = "Copied";
    setTimeout(() => (words.textContent = label), 1500);
  }, icon("copy"), words);
}

/**
 * Everything an add-on asks for. The answers and what wakes someone go into `now` when `done` is
 * called. `agent` is their ID, if they've been made.
 */
function addonForm(addon, now, agent, done) {
  const isOn = now.addons.includes(addon.id);
  const saved = now.addon_settings[addon.id] ?? {};
  const answers = { ...saved };
  const wrong = make("p", "wrong");
  wrong.setAttribute("role", "alert");
  wrong.hidden = true;
  const problem = (error) => {
    wrong.textContent = refer(String(error));
    wrong.hidden = !error;
  };
  const openLink = (url) => invoke("open_link", { url }).catch(problem);
  const news = make("div", "stack");
  news.hidden = true;
  /** What there is to pick from, by setting, once the add-on has looked. */
  const found = {};
  /** What to draw again when that changes. */
  const redraw = [];
  /** Who the user is there, if setup found it. */
  let owner = null;
  const yours = addon.settings.find(({ kind }) => kind === "you");
  const me = () => (yours && answers[yours.id]) || owner?.id;
  /** The allow list, which other settings can go by too. */
  let allowed = null;

  const isNeeded = ({ kind, optional }) => !optional && ["text", "secret", "sign-in"].includes(kind);
  const lacking = (except) => addon.settings.find((asked) => asked.id !== except && isNeeded(asked) && !answers[asked.id]?.length);
  /** What it needs before anything else makes sense. Folds away once it works. */
  const first = make("div", "stack");
  const rest = make("div", "stack");
  rest.hidden = !isOn && Boolean(lacking());
  first.hidden = isOn;
  /** Runs its setup. `signIn` is the setting whose button was pressed. */
  async function check(signIn) {
    if (!addon.commands.length || lacking(signIn)) return;
    const mine = ++checks;
    problem("");
    const says = [];
    const more = [];
    const waiting = make("p", "quiet waiting", signIn ? "Waiting for your browser" : "Checking");
    news.replaceChildren(waiting);
    news.hidden = false;
    const told = new Channel();
    told.onmessage = (one) => {
      if (mine !== checks) return;
      if (one.says) says.push(make("span", "good", icon("check"), one.says));
      if (one.note) more.push(make("small", "", refer(one.note)));
      if (one.link) says.push(button("quiet-button", () => openLink(one.link.url), icon("plus"), refer(one.link.name)));
      if (one.signed_in) answers[one.signed_in] = `new ${Date.now()}`;
      if (one.open) waiting.replaceWith(make("div", "setting-up", make("b", "", "Waiting for you to sign in"),
        make("div", "chips", button("main", () => openLink(one.open), icon("cloud"), "Open in the browser"), copyButton(one.open, "Copy the address"))));
      if (one.you) owner = one.you;
      Object.assign(found, one.options);
      if (one.you || one.options) for (const act of redraw) act();
    };
    let works = true;
    try {
      await invoke("check_addon", { form: now.form, number: mine, agent: agent ?? null, addon: addon.id, answers, signIn: signIn ?? null, told });
    } catch (error) {
      works = false;
      if (mine === checks) problem(error);
    }
    if (mine !== checks) return;
    if (signIn) signs[signIn]?.();
    const isDone = works && says.length > 0 && !lacking();
    first.hidden = isDone || !first.childElementCount;
    if (works && !lacking()) rest.hidden = false;
    const change = iconButton("edit", `Change the ${addon.settings.find(isNeeded)?.name}`, () => {
      first.hidden = !first.hidden;
      first.querySelector("input")?.focus();
    });
    news.replaceChildren(...(says.length ? [make("div", "connected", ...says, ...(isDone && addon.settings.some(isNeeded) ? [change] : []))] : []), ...more);
    news.hidden = !news.childElementCount;
  }
  const signs = {};
  const search = async (name) => {
    try {
      const said = await invoke("search_addon", { form: now.form, agent: agent ?? null, addon: addon.id, answers, name });
      return said.flatMap(({ options }) => Object.values(options ?? {}).flat());
    } catch (error) {
      problem(error);
      return [];
    }
  };

  /** Settings shown as part of another. */
  const within = (asked) => addon.settings.filter((one) => one.in === asked.id);
  /** What stops it from being saved, in words. */
  const checked = [];
  const inputs = {
    text(asked) {
      const input = box("input", { value: answers[asked.id] ?? "", autocomplete: "off", spellcheck: false });
      input.addEventListener("input", () => (answers[asked.id] = input.value.trim()));
      input.addEventListener("change", () => check());
      return input;
    },
    you(asked) {
      const input = box("input", { value: answers[asked.id] ?? "", autocomplete: "off", spellcheck: false });
      input.addEventListener("input", () => (answers[asked.id] = input.value.trim()));
      redraw.push(() => {
        if (!answers[asked.id] && document.activeElement !== input) input.value = answers[asked.id] = owner?.id ?? "";
      });
      checked.push(() => (!answers[asked.id] && addon.settings.some(({ id, kind }) => kind === "choice" && answers[id] === "you") ? "\"Only you\" needs your user ID." : ""));
      return input;
    },
    people(asked) {
      const parts = within(asked);
      allowed = peopleField({
        asked, answers, found, me, search, who: parts.find(({ id }) => id === "who"), roles: parts.filter(({ kind }) => kind === "pick"),
      });
      redraw.push(allowed.draw);
      checked.push(allowed.lacks);
      return allowed.place;
    },
    channels(asked) {
      const parts = within(asked);
      const made = channelsField({
        asked, answers, found, changed: () => drawLinked(), lend: allowed?.lend,
        servers: parts.find(({ id }) => id === "servers"), only: parts.find(({ id }) => id === "only"), others: parts.filter(({ kind }) => kind === "choice"),
      });
      redraw.push(made.draw);
      checked.push(made.lacks);
      return made.place;
    },
    secret(asked) {
      const input = box("input", { type: "password", autocomplete: "off", placeholder: answers[asked.id] ? "Saved" : "Paste it here" });
      input.addEventListener("input", (event) => {
        answers[asked.id] = input.value.trim() || saved[asked.id] || "";
        if (event.inputType === "insertFromPaste") check();
      });
      input.addEventListener("change", () => check());
      return input;
    },
    "sign-in"(asked) {
      const words = make("span");
      const act = button("main", () => {
        const needs = lacking(asked.id);
        return needs ? problem(`First, the ${needs.name}.`) : check(asked.id);
      }, icon("key"), words);
      signs[asked.id] = () => {
        words.textContent = answers[asked.id] ? "Sign in again" : "Sign in";
        act.className = answers[asked.id] ? "quiet-button" : "main";
      };
      signs[asked.id]();
      return act;
    },
    choice(asked) {
      const chips = make("div", "chips");
      const draw = () => chips.replaceChildren(...asked.choices.map(({ id, name }, at) => {
        const chip = button("chip", () => {
          answers[asked.id] = id;
          draw();
          drawLinked();
          chips.children[at].focus();
        }, refer(name));
        chip.setAttribute("aria-pressed", (answers[asked.id] ?? asked.choices[0].id) === id);
        return chip;
      }));
      draw();
      return chips;
    },
    pick(asked) {
      const made = pickField({ picked: answers[asked.id] ?? [], options: () => found[asked.id] ?? [], changed(ids) {
        answers[asked.id] = ids;
        drawLinked();
      } });
      redraw.push(made.draw);
      return made.place;
    },
  };
  const draw = (asked) => {
    const { id, name, about, kind, steps, link } = asked;
    const title = name[0].toUpperCase() + name.slice(1);
    const made = make("div", "asked field", make("span", "", refer(title)),
      ...(steps.length ? [make("ol", "steps-to", ...steps.map((step) => make("li", "", refer(step))))] : []),
      ...(link ? [button("quiet-button", () => openLink(link.url), icon("cloud"), link.name)] : []));
    made.dataset.setting = id;
    if (asked.needs) linked.set(made, asked);
    const input = inputs[kind](asked);
    if (input.matches("input")) input.setAttribute("aria-label", title);
    made.append(input, ...(about ? [make("small", "", refer(about))] : []));
    return made;
  };

  // What wakes them. If something couldn't happen until now, it starts as the add-on suggests.
  const wakes = Object.fromEntries(addon.events.map((event) => {
    const wakesNow = now.wake.some((rule) => rule.on === event.on);
    return [event.on, wakesNow || (event.wakes && (!isOn || isOff(event, addon.settings, saved)))];
  }));
  const events = make("div", "stack");
  const linked = new Map();
  /** What depends on other answers. */
  const drawLinked = () => {
    for (const [made, asked] of linked) made.hidden = isOff(asked, addon.settings, answers);
    events.replaceChildren(...addon.events.filter((event) => !isOff(event, addon.settings, answers)).map(({ on, about }) =>
      toggle(refer(about ?? on), "", wakes[on], (wanted) => (wakes[on] = wanted))));
  };
  const waking = addon.events.length ? [make("h3", "", refer("What wakes them")), events] : [];

  const more = make("details", "fold", make("summary", "", icon("settings"), "More"));
  const finish = () => {
    const needs = lacking();
    if (needs) return problem(`It needs the ${needs.name}.`);
    const why = checked.map((lacks) => lacks()).find(Boolean);
    if (why) return problem(why);
    allowed?.tidy();
    now.addon_settings[addon.id] = answers;
    for (const event of addon.events) {
      if (isOff(event, addon.settings, answers)) continue;
      const { on, settle } = event;
      const rules = now.wake.filter((one) => one.on === on);
      if (!wakes[on]) now.wake = now.wake.filter((one) => one.on !== on);
      else if (!rules.length) now.wake = [...now.wake, { on, from: [], message: null, settle: settle ?? null, at_most_every: null, quiet: null }];
    }
    done();
  };
  const alone = addon.settings.filter((asked) => !asked.in);
  first.append(...alone.filter(isNeeded).map(draw));
  const folded = alone.filter((asked) => asked.more && !isNeeded(asked));
  if (folded.length) more.append(make("div", "stack", ...waking, ...folded.map(draw)));
  rest.append(...alone.filter((asked) => !asked.more && !isNeeded(asked)).map(draw),
    ...(folded.length ? [more] : waking), button("main", finish, isOn ? "Save" : "Turn on"));
  drawLinked();
  // Whatever was wrong is being dealt with.
  for (const kind of ["click", "input"]) rest.addEventListener(kind, () => problem(""), true);
  check();
  return [make("small", "", say(addon.about)), news, first, rest, wrong, ...runs(addon)];
}
