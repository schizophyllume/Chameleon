// Add-ons, skills, what wakes someone, and helpers.
import { icon } from "./icons.js";
import { box, button, field, iconButton, invoke, make, toggle } from "./parts.js";
import { refer } from "./say.js";

/** Shows someone, and maybe says something to them first. */
export const openAgent = (id, say) => dispatchEvent(new CustomEvent("open-agent", { detail: { id, say } }));

/** Which add-ons and skills are on. `changed` gets `{ addons, skills }`, and `names` by ID. `more` goes at the end. */
export function extraFields(chosen, changed, problem, ...more) {
  const now = { addons: [...chosen.addons], skills: [...chosen.skills], names: {} };
  const list = make("div", "stack");
  const row = (kind, { id, name, about, commands = [], problem: broken }) => {
    if (broken) return make("p", "wrong", `${name}: ${broken}`);
    const made = toggle(name, about, now[kind].includes(id), (on) => {
      now[kind] = on ? [...now[kind], id] : now[kind].filter((one) => one !== id);
      changed(now);
    });
    // It isn't held in by a container, so say what's about to run.
    if (commands.length) made.firstChild.append(make("small", "runs", `Runs as you: ${commands.join(", ")}`));
    return made;
  };
  const draw = () => invoke("extras").then(({ addons, skills }) => {
    for (const { id, name } of addons) now.names[id] = name;
    list.replaceChildren(
      ...(addons.length ? [make("h3", "", "Add-ons"), ...addons.map((addon) => row("addons", addon))] : []),
      ...(skills.length ? [make("h3", "", "Skills"), ...skills.map((skill) => row("skills", { ...skill, name: skill.id }))] : []));
  }, problem);
  const add = button("add", async () => {
    try {
      const folder = await window.__TAURI__.dialog.open({ directory: true });
      if (!folder) return;
      for (const { kind, id } of await invoke("add_extra", { folder })) now[`${kind}s`].push(id);
      await draw();
      changed(now);
    } catch (error) {
      problem(error);
    }
  }, icon("folderPlus"), "Add from a folder");
  draw();
  return make("div", "stack", make("div", "kinds",
    make("b", "", "Add-on"), make("span", "", refer("A small program that gives them something new: tools (an MCP server), messages from somewhere like Discord, or another kind of memory.")),
    make("b", "", "Skill"), make("span", "", refer("Written instructions they read when they need them."))), list, add, ...more);
}

const SOONEST = { "": "Every time", "10m": "At most every 10 minutes", "1h": "At most every hour", "1d": "At most once a day" };
const PAUSES = { "10s": "10 seconds of quiet", "30s": "30 seconds of quiet", "2m": "2 minutes of quiet", "10m": "10 minutes of quiet" };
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

const ids = (label, value, about, changed) => {
  const input = box("input", { value: value.join(", "), autocomplete: "off", spellcheck: false });
  input.addEventListener("input", () => changed(input.value.split(",").map((one) => one.trim()).filter(Boolean)));
  return field(label, input, about);
};

/** What wakes someone. `addons` are the IDs that are on, and `changed` gets `{ wake, missed }`. */
export function wakeFields({ wake, missed }, addons, agent, changed, problem) {
  let rules = wake.map((rule) => ({ ...rule }));
  /** What the add-ons that are on can wake someone for. */
  let offered = [];
  const list = make("div", "stack");
  const tell = () => changed({ wake: rules.filter((rule) => rule.on.trim()).map((rule) => ({ ...rule, on: rule.on.trim() })), missed });
  const add = (on) => rules.push({ on, from: [], message: null, settle: null, at_most_every: null, quiet: null });
  const remove = (rule) => {
    rules = rules.filter((one) => one !== rule);
    tell();
    draw();
  };
  const set = (rule, part, value) => {
    rule[part] = value;
    tell();
  };
  /** A switch with more under it while it's on. */
  const opens = (title, about, on, changed, ...inside) => {
    const more = make("div", "inside stack", ...inside);
    more.hidden = !on;
    return make("div", "stack", toggle(title, about, on, (now) => {
      more.hidden = !now;
      changed(now);
    }), more);
  };
  const details = (rule) => {
    let settle = rule.settle ?? "30s";
    const quiet = rule.quiet ?? { from: "23:00", to: "08:00", except: [] };
    quiet.except ??= [];
    const hours = (part, label) => pick(label, HALF_HOURS, quiet[part], sayClock, (time) => {
      quiet[part] = time;
      tell();
    });
    const words = box("textarea", { value: rule.message ?? "", rows: 2, placeholder: "Optional", spellcheck: false });
    words.addEventListener("input", () => set(rule, "message", words.value.trim() || null));
    const fold = make("details", "fold", make("summary", "", icon("next"), "More"),
      make("div", "stack",
        field(refer("What to tell them"), words),
        ids("Only from these IDs", rule.from ?? [], "Commas between them. Empty is anyone.", (from) => set(rule, "from", from)),
        pick("How often", SOONEST, rule.at_most_every ?? "", (every) => `At most every ${every}`, (every) => set(rule, "at_most_every", every || null))));
    fold.open = Boolean(rule.message || rule.from?.length || rule.at_most_every);
    return [
      opens("Wait until it goes quiet", refer("A burst of messages wakes them once."), Boolean(rule.settle), (on) => set(rule, "settle", on ? settle : null),
        pick("How long", PAUSES, settle, (pause) => `${pause} of quiet`, (pause) => set(rule, "settle", (settle = pause)))),
      opens("Quiet hours", refer("What comes then wakes them after."), Boolean(rule.quiet), (on) => set(rule, "quiet", on ? quiet : null),
        make("div", "hours", field("From", hours("from", "Start")), field("To", hours("to", "End"))),
        ids("Who still gets through", quiet.except, "Their IDs, with commas between.", (except) => {
          quiet.except = except;
          tell();
        })),
      fold];
  };
  const keep = toggle(refer("Keep what doesn't wake them"), refer("They see it next time they're up. Off drops it."), missed !== "drop", (on) => {
    missed = on ? "keep" : "drop";
    tell();
  });
  const draw = () => {
    const shown = offered.map(({ on, name }) => {
      const rule = rules.find((one) => one.on === on);
      const row = toggle(on, name, Boolean(rule), (wanted) => {
        if (!wanted) return remove(rule);
        add(on);
        tell();
        draw();
      });
      return { rule, row: rule ? make("div", "rule", row, ...details(rule)) : row };
    });
    // Someone can have a second rule for the same thing, from other people.
    const custom = rules.filter((rule) => !shown.some((one) => one.rule === rule));
    list.replaceChildren(
      ...shown.map(({ row }) => row),
      ...custom.map((rule) => {
        const command = make("code", "command");
        const on = box("input", { value: rule.on, placeholder: "door.rang", autocomplete: "off", spellcheck: false });
        const say = () => (command.textContent = `chameleon wake ${agent ?? "NAME"} ${rule.on.replace("*", "rang") || "door.rang"} "Someone rang"`);
        on.addEventListener("input", () => {
          set(rule, "on", on.value);
          say();
        });
        say();
        return make("div", "rule", make("div", "rule-top", field("What happens", on), iconButton("remove", "Remove this", () => remove(rule))),
          make("div", "", make("small", "", "Any script or program can say it happened:"), command), ...details(rule));
      }));
    keep.hidden = !rules.length && !offered.length;
  };
  draw();
  invoke("extras").then((extras) => {
    const on = extras.addons.filter((addon) => addons.includes(addon.id));
    offered = on.flatMap((addon) => (addon.events ?? []).map((event) => ({ on: event, name: addon.name })));
    draw();
  }, problem);
  return make("div", "stack", list, button("add", () => {
    add("");
    draw();
    list.lastElementChild.querySelector("input").focus();
  }, icon("plus"), "Custom"), keep);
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
