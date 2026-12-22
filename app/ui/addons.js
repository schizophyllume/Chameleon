// Turning add-ons and skills on, finding more, and filling in what an add-on needs.
import { icon } from "./icons.js";
import { box, button, field, iconButton, invoke, make, toggle } from "./parts.js";
import { closePopUp, popUp } from "./popup.js";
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
  /** What each setting shows once the add-on has looked. */
  const found = {};
  const finds = {};
  let you = null;

  const isNeeded = ({ kind, optional }) => !optional && !["choice", "pick"].includes(kind);
  const lacking = (except) => addon.settings.find((asked) => asked.id !== except && isNeeded(asked) && !answers[asked.id]?.length);
  /** Runs its setup. `signIn` is the setting whose button was pressed. */
  async function check(signIn) {
    if (!addon.commands.length || lacking(signIn)) return;
    const mine = ++checks;
    problem("");
    const lines = [];
    const waiting = make("p", "quiet waiting", signIn ? "Waiting for your browser" : "Checking");
    news.replaceChildren(waiting);
    news.hidden = false;
    const told = new Channel();
    told.onmessage = ({ says, note, link, open, options, you: owner, signed_in }) => {
      if (mine !== checks) return;
      if (says) lines.push(make("p", "good", icon("check"), says));
      if (note) lines.push(make("small", "", refer(note)));
      if (link) lines.push(button("quiet-button", () => openLink(link.url), icon("cloud"), refer(link.name)));
      if (signed_in) answers[signed_in] = `new ${Date.now()}`;
      if (open) waiting.replaceWith(make("div", "setting-up", make("b", "", "Waiting for you to sign in"),
        make("div", "chips", button("main", () => openLink(open), icon("cloud"), "Open in the browser"), copyButton(open, "Copy the address"))));
      if (owner) {
        you = owner;
        drawWho();
      }
      for (const [id, all] of Object.entries(options ?? {})) {
        found[id] = all;
        finds[id]?.();
      }
    };
    try {
      await invoke("check_addon", { form: now.form, number: mine, agent: agent ?? null, addon: addon.id, answers, signIn: signIn ?? null, told });
    } catch (error) {
      if (mine === checks) problem(error);
    }
    if (mine !== checks) return;
    news.replaceChildren(...lines);
    news.hidden = !lines.length;
    if (signIn) signs[signIn]?.();
  }
  const signs = {};

  const inputs = {
    text(asked) {
      const input = box("input", { value: answers[asked.id] ?? "", autocomplete: "off", spellcheck: false });
      input.addEventListener("input", () => (answers[asked.id] = input.value.trim()));
      input.addEventListener("change", () => check());
      return input;
    },
    secret(asked) {
      const input = box("input", { type: "password", autocomplete: "off", placeholder: answers[asked.id] ? "Saved" : "Paste it here" });
      input.addEventListener("input", () => (answers[asked.id] = input.value.trim() || saved[asked.id] || ""));
      input.addEventListener("change", () => check());
      return input;
    },
    "sign-in"(asked) {
      const words = make("span");
      const act = button("main", () => {
        const first = lacking(asked.id);
        return first ? problem(`First, the ${first.name}.`) : check(asked.id);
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
          chips.children[at].focus();
        }, refer(name));
        chip.setAttribute("aria-pressed", (answers[asked.id] ?? asked.choices[0].id) === id);
        return chip;
      }));
      draw();
      return chips;
    },
    pick(asked) {
      const place = make("div", "stack");
      finds[asked.id] = () => {
        const all = found[asked.id] ?? [];
        const on = new Set(answers[asked.id] ?? []);
        const groups = Map.groupBy(all, ({ group }) => group ?? "");
        place.closest(".asked").hidden = !all.length;
        place.replaceChildren(...[...groups].map(([group, some]) => make("div", "", ...(group ? [make("small", "", group)] : []),
          make("div", "chips", ...some.map(({ id, name }) => {
            const chip = button("chip", () => {
              on.has(id) ? on.delete(id) : on.add(id);
              answers[asked.id] = [...on];
              chip.setAttribute("aria-pressed", on.has(id));
            }, name);
            chip.setAttribute("aria-pressed", on.has(id));
            return chip;
          })))));
      };
      return place;
    },
  };
  const draw = (asked) => {
    const { name, about, kind, steps, link } = asked;
    const title = name[0].toUpperCase() + name.slice(1);
    const made = make("div", "asked field", make("span", "", refer(title)),
      ...(steps.length ? [make("ol", "steps-to", ...steps.map((step) => make("li", "", refer(step))))] : []),
      ...(link ? [button("quiet-button", () => openLink(link.url), icon("cloud"), link.name)] : []));
    const input = inputs[kind](asked);
    if (input.matches("input")) input.setAttribute("aria-label", title);
    made.append(input, ...(about ? [make("small", "", refer(about))] : []));
    made.hidden = kind === "pick";
    return made;
  };

  // What wakes them, and who can.
  const wakes = Object.fromEntries(addon.events.map(({ on, wakes }) =>
    [on, isOn ? now.wake.some((rule) => rule.on === on) : wakes || now.wake.some((rule) => rule.on === on)]));
  const events = addon.events.map(({ on, about }) => toggle(refer(about ?? on), "", wakes[on], (wanted) => {
    wakes[on] = wanted;
    drawWho();
  }));
  const who = make("div", "field");
  const theirs = now.wake.filter((rule) => rule.on in wakes);
  let only = null;
  const drawWho = () => {
    who.hidden = !you || !Object.values(wakes).some(Boolean);
    if (!you) return;
    only ??= theirs.length > 0 && theirs.every((rule) => rule.from?.length === 1 && rule.from[0] === you.id);
    who.replaceChildren(make("span", "", refer("Who can wake them")), make("div", "chips",
      ...[[false, "Anyone who can message them"], [true, `Only you (${you.name})`]].map(([value, name]) => {
        const chip = button("chip", () => {
          only = value;
          drawWho();
          who.querySelector('[aria-pressed="true"]').focus();
        }, value ? name : refer(name));
        chip.setAttribute("aria-pressed", only === value);
        return chip;
      })));
  };
  drawWho();

  const finish = () => {
    const first = lacking();
    if (first) return problem(`It needs the ${first.name}.`);
    now.addon_settings[addon.id] = answers;
    for (const [on, wanted] of Object.entries(wakes)) {
      const rule = now.wake.find((one) => one.on === on);
      if (!wanted) now.wake = now.wake.filter((one) => one.on !== on);
      else if (!rule) now.wake = [...now.wake, { on, from: only ? [you.id] : [], message: null, settle: null, at_most_every: null, quiet: null }];
      // Unless they chose people themselves.
      else if (only !== null && (!rule.from?.length || (rule.from.length === 1 && rule.from[0] === you.id)))
        now.wake = now.wake.map((one) => (one === rule ? { ...one, from: only ? [you.id] : [] } : one));
    }
    done();
  };
  const isLater = ({ kind }) => ["choice", "pick"].includes(kind);
  // After they're in the page, which a pick looks for.
  queueMicrotask(() => check());
  return [
    make("small", "", say(addon.about)),
    ...addon.settings.filter((asked) => !isLater(asked)).map(draw), news,
    ...addon.settings.filter(isLater).map(draw),
    ...(events.length ? [make("h3", "", refer("What wakes them")), ...events, who] : []),
    wrong, button("main", finish, isOn ? "Save" : "Turn on"), ...runs(addon)];
}
