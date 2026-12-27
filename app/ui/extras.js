// What wakes someone, and helpers.
import { icon } from "./icons.js";
import { box, button, field, iconButton, invoke, make, toggle } from "./parts.js";
import { refer } from "./say.js";

/** Shows someone, and maybe says something to them first. */
export const openAgent = (id, say) => dispatchEvent(new CustomEvent("open-agent", { detail: { id, say } }));

/** When a rule wakes someone, as one choice: `settle` and `at_most_every`. */
const WHENS = {
  " ": "Right away",
  "30s ": "After 30 seconds of quiet",
  "2m ": "After 2 minutes of quiet",
  "10m ": "After 10 minutes of quiet",
  " 10m": "At most every 10 minutes",
  " 1h": "At most every hour",
  " 1d": "At most once a day",
};
/** One that was set another way, such as by them or in the file. */
const sayWhen = (when) => {
  const [settle, most] = when.split(" ");
  return [settle && `After ${settle} of quiet`, most && `at most every ${most}`].filter(Boolean).join(", ").replace(/^a/, "A");
};
const sayClock = (time) => new Date(`2000-01-01T${time}`).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
const HALF_HOURS = Object.fromEntries(Array.from({ length: 48 }, (_, half) => {
  const time = `${String(half >> 1).padStart(2, "0")}:${half % 2 ? "30" : "00"}`;
  return [time, sayClock(time)];
}));

/** `names` by value. One that isn't listed, from the file, still shows. */
function pick(label, names, value, other, changed) {
  const select = box("select");
  const listed = value in names ? names : { ...names, [value]: other(value) };
  // Not from the object's own order, which puts times out of place.
  select.append(...Object.entries(listed).sort(([a], [b]) => (names === HALF_HOURS ? a.localeCompare(b) : 0)).map(([id, name]) => new Option(name, id)));
  select.value = value;
  select.setAttribute("aria-label", label);
  select.addEventListener("change", () => changed(select.value));
  return select;
}

/** Their IDs, typed with commas between. */
const ids = (label, value, changed) => {
  const input = box("input", { value: value.join(", "), placeholder: "Anyone, or IDs: 12, 34", autocomplete: "off", spellcheck: false });
  input.addEventListener("input", () => changed(input.value.split(",").map((one) => one.trim()).filter(Boolean)));
  return field(label, input);
};

/** What wakes someone, in a few words: "discord.mention" is just Discord. */
export const sayWakes = (wake) => [...new Set(wake.map(({ on }) => on.split(".")[0]))].map((name) => name[0].toUpperCase() + name.slice(1)).join(", ");

/** Whether something can't happen, with how its add-on is set up. */
export function isOff({ needs }, settings, answers = {}) {
  const asked = settings.find((one) => one.id === needs);
  if (!asked) return false;
  const answer = answers[needs] ?? asked.choices[0]?.id ?? "";
  return answer === "no" || !answer.length;
}

/** What wakes someone. `addons` are the IDs that are on, and `changed` gets `{ wake, missed }`. */
export function wakeFields({ wake, missed, addon_settings }, addons, agent, changed, problem) {
  let rules = wake.map((rule) => ({ ...rule }));
  /** The add-ons that are on and can wake someone. */
  let offered = [];
  /** The rules whose details are showing. */
  const open = new Set();
  /** The same for everything here. Each rule keeps its own, for the ones made in the file. */
  let quiet = rules.find((rule) => rule.quiet)?.quiet ?? null;
  const list = make("div", "stack");
  const tell = () => changed({ wake: rules.filter((rule) => rule.on.trim()).map((rule) => ({ ...rule, on: rule.on.trim() })), missed });
  const add = (on, settle = null) => {
    const rule = { on, from: [], message: null, settle, at_most_every: null, quiet };
    rules.push(rule);
    return rule;
  };
  const remove = (rule) => {
    rules = rules.filter((one) => one !== rule);
    tell();
    draw();
  };
  const set = (rule, more) => {
    Object.assign(rule, more);
    tell();
  };
  const details = (rule) => {
    const words = box("textarea", { value: rule.message ?? "", rows: 2, placeholder: "Such as: only answer if it's about the garden", spellcheck: false });
    words.addEventListener("input", () => set(rule, { message: words.value.trim() || null }));
    return make("div", "stack", field(refer("A note for them, each time"), words), ids("Only when it's from", rule.from ?? [], (from) => set(rule, { from })));
  };
  /** One thing that can happen: what it is, a switch or `end`, and while it's on, when it wakes them. */
  const row = (title, rule, end, ...inside) => {
    if (!rule) return make("div", "wakes", make("div", "wakes-top", make("span", "", title), end));
    const when = pick(`When: ${title}`, WHENS, `${rule.settle ?? ""} ${rule.at_most_every ?? ""}`, sayWhen, (when) => {
      const [settle, most] = when.split(" ");
      set(rule, { settle: settle || null, at_most_every: most || null });
    });
    const under = make("div", "stack");
    const show = () => {
      under.hidden = !open.has(rule);
      if (open.has(rule) && !under.childElementCount) under.append(details(rule));
      more.setAttribute("aria-expanded", open.has(rule));
    };
    const more = iconButton("settings", "A note, or only from some people", () => {
      open.has(rule) ? open.delete(rule) : open.add(rule);
      show();
    });
    // So it isn't forgotten that it's there.
    if (rule.message || rule.from?.length) open.add(rule);
    show();
    return make("div", "wakes", make("div", "wakes-top", make("span", "", title), end), ...inside, make("div", "wakes-when", when, more), under);
  };
  const onOff = (label, on, act) => {
    const input = box("input", { type: "checkbox", checked: on });
    input.setAttribute("role", "switch");
    input.setAttribute("aria-label", label);
    input.addEventListener("change", () => act(input.checked));
    return input;
  };
  const custom = (rule) => {
    const command = make("code", "command");
    const on = box("input", { value: rule.on, placeholder: "door.rang", autocomplete: "off", spellcheck: false });
    on.setAttribute("aria-label", "A name for it");
    const say = () => (command.textContent = `chameleon wake ${agent ?? "NAME"} ${rule.on.replace("*", "rang") || "door.rang"} "Someone's at the door"`);
    on.addEventListener("input", () => {
      set(rule, { on: on.value });
      say();
    });
    say();
    return row("A script of yours", rule, iconButton("remove", "Remove this", () => remove(rule)),
      make("div", "wakes-script", field("A name for it", on), make("small", "", "The script runs this:"), command));
  };

  // Quiet hours, once for all of it.
  const hours = make("div", "stack");
  const quieten = (now) => {
    quiet = now;
    rules.forEach((rule) => (rule.quiet = quiet));
    tell();
    drawHours();
  };
  /** The user's own IDs, where an add-on knows them. */
  const mine = () => offered.flatMap((addon) => addon.settings.filter(({ kind }) => kind === "you").map(({ id }) => addon_settings?.[addon.id]?.[id])).filter(Boolean);
  const drawHours = () => {
    const pickHour = (part, label) => pick(label, HALF_HOURS, quiet[part], sayClock, (time) => quieten({ ...quiet, [part]: time }));
    const except = quiet?.except ?? [];
    const me = mine();
    const at = [...hours.querySelectorAll("input, select")].indexOf(document.activeElement);
    hours.replaceChildren(
      toggle("Quiet hours", refer("Nothing here wakes them then. It waits until after."), Boolean(quiet), (on) => quieten(on ? { from: "23:00", to: "08:00", except: me } : null)),
      ...(quiet ? [make("div", "inside stack",
        make("div", "hours", field("From", pickHour("from", "From")), field("To", pickHour("to", "To"))),
        ...(me.length ? [toggle(refer("You can still wake them"), "", me.some((id) => except.includes(id)), (on) => quieten({ ...quiet, except: [...except.filter((id) => !me.includes(id)), ...(on ? me : [])] }))] : []))] : []));
    hours.querySelectorAll("input, select")[at]?.focus();
  };
  const keep = toggle(refer("Show them what they missed"), refer("Next time they're awake."), missed !== "drop", (on) => {
    missed = on ? "keep" : "drop";
    tell();
  });
  const draw = () => {
    const known = new Set();
    const shown = offered.flatMap((addon) => {
      const rows = addon.events.flatMap((event) => {
        const { on, about, settle } = event;
        const rule = rules.find((one) => one.on === on);
        known.add(rule);
        if (isOff(event, addon.settings, addon_settings?.[addon.id])) return [];
        const title = refer(about ?? on);
        return [row(title, rule, onOff(title, Boolean(rule), (wanted) => {
          if (!wanted) return remove(rule);
          add(on, settle);
          tell();
          draw();
        }))];
      });
      return rows.length ? [make("div", "wake-group", make("h3", "", addon.name), ...rows)] : [];
    });
    // Someone can have a second rule for the same thing, from other people.
    const others = rules.filter((rule) => !known.has(rule));
    list.replaceChildren(...shown, ...(others.length ? [make("div", "wake-group", make("h3", "", "Yours"), ...others.map(custom))] : []));
    hours.hidden = keep.hidden = !rules.length && !shown.length;
    drawHours();
  };
  draw();
  invoke("extras").then((extras) => {
    offered = extras.addons.filter((addon) => addons.includes(addon.id) && addon.events.length);
    draw();
  }, problem);
  return make("div", "stack", list, button("add", () => {
    add("");
    draw();
    list.lastElementChild.lastElementChild.querySelector("input").focus();
  }, icon("plus"), "A script of yours"), hours, keep);
}

/** Makes a helper for someone and opens their chat. `say` is the first thing they're told. */
export async function getHelp(job, agent, say, source = null) {
  openAgent(await invoke("make_helper", { job, agent, source }), say);
}

/** What a helper can be asked for. */
export const WISH = "What do you want? You can link a GitHub repo, or another harness and say which of its features you'd like.";

/** Asks what someone wants, then makes a helper for it. */
export function askHelper(job, agent, label, problem) {
  const wish = box("textarea", { rows: 4, placeholder: WISH });
  wish.setAttribute("aria-label", "What do you want?");
  const go = button("main", () => wish.value.trim() ? getHelp(job, agent, wish.value.trim()).catch(problem) : wish.focus(), icon("helper"), "Get a helper");
  const ask = make("div", "stack", wish, go);
  ask.hidden = true;
  const start = button("quiet-button", () => {
    start.hidden = true;
    ask.hidden = false;
    wish.focus();
  }, icon("helper"), label);
  return make("div", "stack", start, ask);
}

/** The first thing an import helper is told. */
export const BRING = "Set them up from their old app, please.";

export const fileName = (path) => path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;

/** Picks a folder or zip to bring someone in from. `chosen` is the path so far, if it's shown until later. */
export function bringFields(title, chosen, changed, problem) {
  const picks = make("div", "pictures");
  const set = (path) => {
    chosen = path;
    draw();
    return changed(path);
  };
  const pick = (picture, name, options) => button("quiet-button", async () => {
    try {
      const path = await window.__TAURI__.dialog.open(options);
      if (!path) return;
      if (!options.directory) await invoke("check_zip", { file: path });
      problem("");
      await set(path);
    } catch (error) {
      problem(error);
    }
  }, icon(picture), name);
  const draw = () => picks.replaceChildren(...(chosen
    ? [make("span", "given", icon("folder"), fileName(chosen), iconButton("close", "Don't import it", () => set(null)))]
    : [pick("folder", "Folder", { directory: true }), pick("archive", "Zip file", { filters: [{ name: "Zip files", extensions: ["zip"] }] })]));
  draw();
  return make("div", "bring", make("b", "", title),
    make("small", "", refer("Point to a folder or zip with their chats, notes and personality. A helper sets them up with you, and asks before bringing anything in.")), picks);
}
