// The panel about one agent: how they're doing, and their settings. Clicking a setting opens it
// in place of the panel, and choosing goes back.
import { icon } from "./icons.js";
import { accessFields, box, button, choices, field, heartbeatFields, iconButton, invoke, make, modelChoices, pronounFields, sayAccess, sayTime, toggle } from "./parts.js";
import { extraFields } from "./addons.js";
import { askHelper, BRING, bringFields, getHelp, openAgent, wakeFields } from "./extras.js";
import { refer } from "./say.js";
import { updateOffer } from "./setup.js";
import { isReviewed, reviewToggle, sayPrivate, toldFields } from "./told.js";

const place = document.getElementById("side");
const CACHES = [
  { id: "1h", name: "1 hour", about: "Saves more when you take breaks" },
  { id: "5m", name: "5 minutes", about: "Best when you reply quickly" },
];

/** Which setting is open, and for whom. While one is, the panel isn't redrawn. */
let open = null;
export const closeSetting = () => (open = null);

function time(seconds) {
  const date = new Date(seconds * 1000);
  const today = date.toDateString() === new Date().toDateString();
  return date.toLocaleString([], { ...(!today && { month: "short", day: "numeric" }), hour: "numeric", minute: "2-digit" });
}
const number = (value) => value.toLocaleString();
const short = (value) => new Intl.NumberFormat([], { notation: "compact", maximumFractionDigits: 1 }).format(value);

// To add a setting: its page here, its title and when it starts below, and a `row` in `drawSide`.
// Then `Setting` in crates/core/src/profile.rs saves it, and `Card` in app/src/main.rs shows it.
const EDITORS = {
  model(agent, save) {
    const list = make("div");
    const draw = () => list.replaceChildren(modelChoices({
      load: () => invoke("models_for", { agent: agent.id }),
      chosen: agent.model,
      pick: (model) => save("model", model.id),
      save: "Save",
    }));
    draw();
    return [updateOffer(agent.kind, agent.engine, draw), list];
  },
  cache: (agent, save) => [
    choices({ items: CACHES, chosen: agent.cache, label: "Cache", pick: (item) => save("cache", item.id) }),
  ],
  heartbeat(agent, save) {
    let beat = agent.heartbeat;
    return [heartbeatFields(beat, (now) => (beat = now)), button("main", () => save("heartbeat", beat), "Save")];
  },
  access(agent, save, problem) {
    let access = agent.access;
    return [accessFields(access, (now) => (access = now), problem, { kind: agent.kind, privateRecord: agent.private_transcripts }), button("main", () => save("access", access), "Save")];
  },
  memory: (agent, save, problem) => [
    ...(agent.transcripts ? [toggle("Keep the record private", refer(sayPrivate(agent)), agent.private_transcripts, (on) => save("private_transcripts", on))] : []),
    ...(agent.memory === "none" || agent.memory_addon ? [] : [reviewToggle(agent, (on) => save("background_review", on))]),
    askHelper("memory", agent.id, "Build a custom one", problem),
    bringFields("Import from another app", null, (source) => getHelp("import", agent.id, BRING, source), problem),
  ],
  extras(agent, save, problem) {
    let saved = agent;
    const change = async ({ addons, skills, wake, addon_settings, form }) => {
      const same = (one, other) => JSON.stringify(one) === JSON.stringify(other);
      for (const [addon, answers] of Object.entries(addon_settings)) {
        if (!same(answers, saved.addon_settings[addon])) await invoke("answer_addon", { form, agent: agent.id, addon, answers });
      }
      const all = { addons, skills, wake };
      for (const [set, to] of Object.entries(all)) {
        if (!same(to, saved[set]) && !(await save(set, to, true))) return;
      }
      saved = { ...all, addon_settings };
    };
    // One at a time, so the newest is what stays.
    let last = Promise.resolve();
    return [extraFields(agent, (now) => (last = last.then(() => change(now)).catch(problem)), problem, askHelper("addon", agent.id, "Make one with a helper", problem))];
  },
  wake(agent, save, problem) {
    let now = agent;
    return [wakeFields(agent, agent.addons, agent.id, (chosen) => (now = chosen), problem),
      button("main", async () => (await save("missed", now.missed, true)) && save("wake", now.wake), "Save")];
  },
  soul(agent, save, problem) {
    const words = box("textarea", { rows: 14, disabled: true });
    invoke("soul", { agent: agent.id }).then((soul) => Object.assign(words, { value: soul.trim(), disabled: false }), problem);
    let { pronouns, can_edit_self, up_to_them } = agent;
    const undecided = up_to_them.includes("pronouns");
    let later = agent.helps ? undefined : undecided;
    // They can change these too, so only what's different is saved.
    const savePronouns = async () =>
      (pronouns === agent.pronouns || (await save("pronouns", pronouns, true)))
      && (Boolean(later) === undecided || (await save("up_to_them", [...up_to_them.filter((own) => own !== "pronouns"), ...(later ? ["pronouns"] : [])], true)));
    return [
      ...pronounFields(pronouns, (now, theirs) => ([pronouns, later] = [now, theirs]), later),
      field(refer("Who they are"), words),
      ...(agent.helps ? [] : [toggle(refer("Let them edit this"), "", can_edit_self, (on) => (can_edit_self = on))]),
      button("main", async () => !words.disabled && (await savePronouns()) && (can_edit_self === agent.can_edit_self || (await save("can_edit_self", can_edit_self, true))) && save("soul", words.value), "Save"),
    ];
  },
  told: (agent, save, problem, edit) => [toldFields({
    load: () => invoke("told", { agent: agent.id }),
    change: (id, text) => save("prompt", [id, text], true),
    pages: { name: () => edit("soul"), soul: () => edit("soul") },
    problem,
    time: { on: agent.tell_time, about: "Starts with the next message.", changed: (on) => save("tell_time", on, true) },
    tools: { off: agent.tools_off, kind: agent.kind, changed: (off) => save("tools_off", off, true) },
  })],
};
const TITLES = { extras: "Add-ons and skills", wake: "Wakes for", model: "Model", memory: "Memory", cache: "Cache kept for", heartbeat: "Heartbeat", access: "Can touch", soul: "Personality", told: "What they're told" };
const MEMORIES = { archive: "Notes and an archive", file: "Just notes", none: "No memory" };
const NEXT_CHAT = "Starts with their next new chat.";
/** When a change starts to count. Without one, it's straight away. */
const STARTS = {
  model: NEXT_CHAT, memory: NEXT_CHAT, extras: "Starts with your next message.", cache: NEXT_CHAT, soul: NEXT_CHAT, told: NEXT_CHAT,
  access: "Taking something away works at once. Anything new starts with their next new chat.",
};

/** Everything ever used, and the last reply. */
export function tokensCard(tokens, usage) {
  const all = tokens.input + tokens.output;
  const card = make("div", "card tokens",
    make("div", "tokens-top", icon("tokens"), "Lifetime tokens"),
    make("strong", "", all < 100000 ? number(all) : short(all)));
  card.querySelector("strong").title = number(all);
  if (all) {
    const parts = [["From cache", tokens.cached], ["New", tokens.input - tokens.cached], [refer("Written by them"), tokens.output]];
    const bar = make("div", "bar", ...parts.map(([, value]) => {
      const part = make("i");
      part.style.flexGrow = value;
      return part;
    }));
    const key = make("dl", "", ...parts.map(([name, value]) =>
      make("div", "", make("dt", "", name), make("dd", "", value < 100000 ? number(value) : short(value)))));
    const since = new Date(tokens.since * 1000).toLocaleDateString([], { dateStyle: "medium" });
    card.append(bar, key, make("small", "", `Since ${since}`));
    if (usage) card.append(make("small", "", `Last reply: ${number(usage.input)} in, ${number(usage.output)} out`));
  } else card.append(make("small", "", "None yet"));
  return card;
}

export function drawSide(agent, usage, saved) {
  if (open === agent.id) return;
  let changed = false;
  const back = async (setting) => {
    open = null;
    if (changed) await saved();
    else drawSide(agent, usage, saved);
    place.querySelector(`[data-setting="${setting}"]`)?.focus();
  };
  const edit = (setting) => {
    open = agent.id;
    const wrong = make("p", "wrong");
    wrong.setAttribute("role", "alert");
    wrong.hidden = true;
    const problem = (error) => {
      wrong.textContent = String(error);
      wrong.hidden = !error;
    };
    const save = async (set, to, more) => {
      try {
        await invoke("change", { agent: agent.id, setting: { set, to } });
        changed = true;
        if (more) return true;
        open = null;
        await saved();
        place.querySelector(`[data-setting="${setting}"]`)?.focus();
      } catch (error) {
        problem(error);
      }
    };
    const sheet = make("div", "sheet",
      make("div", "sheet-top", iconButton("back", "Back", () => back(setting)), make("h2", "", refer(TITLES[setting]))),
      ...EDITORS[setting](agent, save, problem, edit), wrong);
    if (STARTS[setting]) sheet.append(make("p", "quiet", refer(STARTS[setting])));
    sheet.addEventListener("keydown", (event) => event.key === "Escape" && back(setting));
    place.replaceChildren(sheet);
    sheet.querySelector("button").focus();
  };

  /** A setting. Without a name, it can't be changed. */
  const row = (picture, label, value, about, setting) => {
    const words = make("span", "", make("small", "", label), make("b", "", value), ...(about ? [make("small", "", about)] : []));
    if (!setting) return make("div", "row", icon(picture), words);
    const made = button("row", () => edit(setting), icon(picture), words, icon("next"));
    made.dataset.setting = setting;
    return made;
  };

  // "haiku" doesn't say which one, so show what the engine says it's running.
  const exact = agent.exact_model;
  const named = exact ?? agent.model ?? `${agent.engine}'s default`;
  const isExact = exact || !["claude", "codex"].includes(agent.kind);
  const from = exact && agent.model && exact !== agent.model ? `${agent.engine}, set to “${agent.model}”`
    : isExact ? agent.engine : `${agent.engine}. The exact name shows in the next chat`;
  const beat = agent.status?.heartbeat;
  const beats = agent.heartbeat && beat
    ? `Next ${time(beat.next)}${beat.last ? `, last ${time(beat.last)}` : ""}` : "";

  const cards = [make("div", "card rows",
    row("model", "Model", named, from, agent.can_choose_model && "model"),
    row("memory", "Memory", agent.memory_addon ?? MEMORIES[agent.memory],
      [!agent.transcripts ? "No full record" : agent.private_transcripts ? "Full record, only for you" : "Full record", isReviewed(agent) && "background review"].filter(Boolean).join(", "), !agent.helps && "memory"),
    row("heartbeat", "Heartbeat", agent.heartbeat ? `Every ${sayTime(agent.heartbeat.every)}` : "Off", beats, "heartbeat"),
    row("cache", "Cache kept for", agent.cache ? sayTime(agent.cache) : `${agent.engine} decides`, "", agent.cache && "cache"),
    ...(agent.helps ? [] : [
      row("addon", "Add-ons and skills", [...agent.addon_names, ...agent.skills].join(", ") || "None", "", "extras"),
      row("bell", "Wakes for", agent.wake.map((rule) => rule.on).join(", ") || "Nothing else", "", "wake")]),
    row("ask", "Can touch", ...sayAccess(agent.access), "access"),
    row("words", "Personality", refer("Who they are"), agent.pronouns ?? (agent.up_to_them.includes("pronouns") ? "Pronouns up to them" : ""), "soul"),
    row("look2", refer("What they're told"), "At the start of every chat", "", "told"))];

  if (agent.helps) cards.unshift(helperCard(agent));

  const addons = Object.values(agent.status?.addon_problems ?? {});
  if (addons.length) cards.unshift(make("div", "card warning", icon("problem"), make("div", "", ...addons.map((one) => make("p", "", one)))));
  const trouble = agent.status?.problem ?? (beat?.problem && `Last heartbeat: ${beat.problem}`);
  if (trouble) cards.unshift(make("div", "card warning", icon("problem"), make("p", "", trouble)));

  if (agent.status?.tokens) cards.push(tokensCard(agent.status.tokens, usage));
  if (!agent.helps) cards.push(button("row manage", () => manage(agent, saved), icon("settings"), make("b", "", `Manage ${agent.name}`), icon("next")));
  place.replaceChildren(...cards);
}

const sure = document.getElementById("sure");
/** A question or some choices, in a box over everything. */
export function askInBox(words, ...rest) {
  const title = make("h2", "", words);
  title.id = "sure-title";
  sure.setAttribute("aria-labelledby", title.id);
  sure.replaceChildren(title, ...rest);
  if (!sure.open) sure.showModal();
}

/** Sleep, or delete. */
function manage(agent, saved) {
  const wrong = make("p", "wrong");
  wrong.hidden = true;
  const row = (picture, name, about, act) =>
    button("row", act, icon(picture), make("span", "", make("b", "", name), about && make("small", "", refer(about))), icon("next"));
  const sleep = async () => {
    try {
      await invoke("change", { agent: agent.id, setting: { set: "asleep", to: !agent.asleep } });
      sure.close();
      await saved();
    } catch (error) {
      wrong.textContent = String(error);
      wrong.hidden = false;
    }
  };
  const close = iconButton("close", "Close", () => sure.close());
  close.classList.add("dialog-close");
  askInBox(`Manage ${agent.name}`, close, make("div", "rows",
    agent.asleep ? row("wake", "Wake up", "", sleep)
      : row("sleep", "Put to sleep", "Everything they have is kept. Nothing runs until you wake them.", sleep),
    row("remove", "Delete", "Permanent.", () => sureToDelete(agent))), wrong);
}

/** Asks before deleting someone. */
function sureToDelete(agent) {
  const wrong = make("p", "wrong");
  wrong.setAttribute("role", "alert");
  wrong.hidden = true;
  const keep = button("quiet-button", () => sure.close(), `Keep ${agent.name}`);
  const go = button("no", async () => {
    go.disabled = keep.disabled = true;
    try {
      await invoke("delete", { agent: agent.id });
      sure.close();
      dispatchEvent(new CustomEvent("agent-deleted", { detail: agent.id }));
    } catch (error) {
      wrong.textContent = String(error);
      wrong.hidden = false;
      go.disabled = keep.disabled = false;
    }
  }, icon("remove"), "Delete");
  askInBox(`Delete ${agent.name}?`,
    make("p", "", make("b", "", "This is permanent. "), refer("Their memory, keepsakes and past chats go too, and so do any helpers made for them.")),
    wrong, make("div", "answers", go, keep));
  keep.focus();
}
// A click outside the box lands on the dialog itself.
sure.addEventListener("click", (event) => event.target === sure && sure.close());

/** The way to let a helper go. */
function helperCard(agent) {
  const card = make("div", "card helper");
  const wrong = make("p", "wrong");
  wrong.hidden = true;
  const ask = () => card.replaceChildren(
    make("b", "", "Remove this helper?"), make("small", "", refer("What they made stays. This chat goes.")),
    make("div", "answers",
      button("main", async () => {
        try {
          await invoke("remove_helper", { agent: agent.id });
          openAgent(agent.helps.agent);
        } catch (error) {
          wrong.textContent = String(error);
          wrong.hidden = false;
        }
      }, "Remove"),
      button("quiet-button", draw, "Keep")), wrong);
  const draw = () => card.replaceChildren(button("row", ask, icon("check"), make("span", "", make("b", "", "All done?"), make("small", "", "Let this helper go")), icon("next")));
  draw();
  return card;
}

export function clearSide() {
  open = null;
  place.replaceChildren();
}
