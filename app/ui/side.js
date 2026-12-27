// The panel about one agent: how they're doing, and how they're set up. agent.js changes that.
import { icon } from "./icons.js";
import { button, iconButton, invoke, make, sayAccess, sayTime, toggle } from "./parts.js";
import { openAgent, sayWakes } from "./extras.js";
import { refer } from "./say.js";
import { change, theme } from "./theme.js";
import { isReviewed } from "./told.js";

const place = document.getElementById("side");

/** Whose panel shows what to pick for it. While it does, it isn't redrawn. */
let choosing = null;
export const stopChoosing = () => (choosing = null);

function time(seconds) {
  const date = new Date(seconds * 1000);
  const today = date.toDateString() === new Date().toDateString();
  return date.toLocaleString([], { ...(!today && { month: "short", day: "numeric" }), hour: "numeric", minute: "2-digit" });
}
const number = (value) => value.toLocaleString();
const short = (value) => new Intl.NumberFormat([], { notation: "compact", maximumFractionDigits: 1 }).format(value);

export const TITLES = { extras: "Add-ons and skills", wake: "Wakes for", keys: "Keys", model: "Model", effort: "Effort", memory: "Memory", cache: "Cache kept for", heartbeat: "Heartbeat", access: "Can touch", soul: "Personality", told: "What they're told", who: "Who they are", more: "More" };
/** Everything the panel can show. */
const SHOWN = ["model", "effort", "heartbeat", "cache", "memory", "extras", "wake", "keys", "access", "folder", "soul", "told", "context", "tokens"];
export const PARTS = { model: "model", effort: "effort", heartbeat: "heartbeat", cache: "cache", memory: "memory", extras: "addon", wake: "bell", keys: "key", access: "ask", folder: "folder", soul: "words", told: "look2", context: "context", tokens: "tokens", who: "person", more: "list" };
const EFFORTS = { xhigh: "Extra high" };
export const sayEffort = (id) => EFFORTS[id] ?? id[0].toUpperCase() + id.slice(1);
const MEMORIES = { archive: "Notes and an archive", file: "Just notes", none: "No memory" };
const NEARLY = 90;

/** How full the chat is. */
export function contextCard(context) {
  const card = make("div", "card tokens", make("div", "tokens-top", icon("context"), "Context window"));
  if (!context) {
    card.append(make("small", "", "Shows after the next reply"));
    return card;
  }
  const { used, most } = context;
  if (!most) {
    card.append(make("strong", "", short(used)), make("small", "", "tokens in this chat"));
    return card;
  }
  const full = Math.min(100, Math.round((used / most) * 100));
  const bar = make("i");
  bar.style.width = `${full}%`;
  card.append(make("strong", "", `${full}%`), make("div", full >= NEARLY ? "full nearly" : "full", bar), make("small", "", `${short(used)} of ${short(most)} tokens`));
  card.title = `${number(used)} of ${number(most)} tokens`;
  return card;
}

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

/** `edit` opens one of their settings. */
export function drawSide(agent, chat, edit) {
  if (choosing === agent.id) return;
  /** A setting. Without a name, it can't be changed. */
  const row = (part, label, value, about, setting) => {
    const picture = PARTS[part];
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

  const own = !agent.helps;
  const failed = (error) => place.prepend(make("p", "wrong", String(error)));
  const rows = {
    model: row("model", "Model", named, from, agent.can_choose_model && "model"),
    effort: agent.can_choose_effort && row("effort", "Effort", agent.effort ? sayEffort(agent.effort) : `${agent.engine}'s default`, "", "effort"),
    heartbeat: row("heartbeat", "Heartbeat", agent.heartbeat ? `Every ${sayTime(agent.heartbeat.every)}` : "Off", beats, "heartbeat"),
    cache: row("cache", "Cache kept for", agent.cache ? sayTime(agent.cache) : `${agent.engine} decides`, "", agent.cache && "cache"),
    memory: row("memory", "Memory", agent.memory_addon ?? MEMORIES[agent.memory],
      [!agent.transcripts ? "No full record" : agent.private_transcripts ? "Full record, only for you" : "Full record", isReviewed(agent) && "background review"].filter(Boolean).join(", "), own && "memory"),
    extras: own && row("extras", "Add-ons and skills", [...agent.addon_names, ...agent.skills].join(", ") || "None", "", "extras"),
    wake: own && row("wake", "Wakes for", sayWakes(agent.wake) || "Nothing else", "", "wake"),
    keys: own && row("keys", "Keys", agent.keys.join(", ") || "None", "", "keys"),
    access: row("access", "Can touch", ...sayAccess(agent.access), "access"),
    folder: own && button("row", () => invoke("open_folder", { agent: agent.id }).catch(failed),
      icon("folder"), make("span", "", make("small", "", refer("Their folder")), make("b", "", "Open it")), icon("next")),
    soul: row("soul", "Personality", refer("Who they are"), agent.pronouns ?? (agent.up_to_them.includes("pronouns") ? "Pronouns up to them" : ""), "who"),
    told: row("told", refer("What they're told"), "At the start of every chat", "", "told"),
  };

  const shown = Object.keys(rows).filter((part) => rows[part] && theme.side.includes(part));
  const cards = shown.length ? [make("div", "card rows", ...shown.map((part) => rows[part]))] : [];

  if (agent.status?.allowed?.length) cards.unshift(make("div", "card rows", chat.allowed(agent.status.allowed)));
  if (agent.helps) cards.unshift(helperCard(agent));

  const addons = Object.values(agent.status?.addon_problems ?? {});
  if (addons.length) cards.unshift(make("div", "card warning", icon("problem"), make("div", "", ...addons.map((one) => make("p", "", one)))));
  const trouble = agent.status?.problem ?? (beat?.problem && `Last heartbeat: ${beat.problem}`);
  if (trouble) cards.unshift(make("div", "card warning", icon("problem"), make("p", "", trouble)));

  // Antigravity doesn't say.
  if (agent.status && agent.kind !== "antigravity" && theme.side.includes("context")) cards.push(contextCard(agent.status.context));
  if (agent.status?.tokens && theme.side.includes("tokens")) cards.push(tokensCard(agent.status.tokens, chat.usage));
  cards.push(make("div", "side-end",
    button("row manage", () => edit("who"), icon("settings"), make("b", "", `Manage ${agent.name}`), icon("next")),
    iconButton("edit", "Choose what's shown here", () => {
      choosing = agent.id;
      place.replaceChildren(chooseShown(() => {
        choosing = null;
        drawSide(agent, chat, edit);
      }, failed));
      place.querySelector("button").focus();
    })));
  show(...cards);
}

/** Puts these in the panel. The keyboard stays on the same setting. */
function show(...cards) {
  const on = place.contains(document.activeElement) && document.activeElement.dataset.setting;
  place.replaceChildren(...cards);
  if (on) place.querySelector(`[data-setting="${on}"]`)?.focus();
}

/** A page in the panel, with a way back. */
function sheet(title, back, ...inside) {
  const made = make("div", "sheet", make("div", "sheet-top", iconButton("back", "Back", back), make("h2", "", title)), ...inside);
  made.addEventListener("keydown", (event) => event.key === "Escape" && back());
  return made;
}

/** Saved with the theme, so it's the same for everyone. */
function chooseShown(back, problem) {
  const name = { folder: "Their folder", context: "Context window", tokens: "Lifetime tokens", ...TITLES };
  return sheet("Show in this panel", back, ...SHOWN.map((part) =>
    toggle(refer(name[part]), "", theme.side.includes(part), (on) =>
      change({ side: SHOWN.filter((one) => (one === part ? on : theme.side.includes(one))) }, problem))),
  make("p", "quiet", "The same for everyone. The rest is under Manage."));
}

const sure = document.getElementById("sure");
export const closeBox = () => sure.close();
/** A question or some choices, in a box over everything. */
export function askInBox(words, ...rest) {
  const title = make("h2", "", words);
  title.id = "sure-title";
  sure.setAttribute("aria-labelledby", title.id);
  sure.replaceChildren(title, ...rest);
  if (!sure.open) sure.showModal();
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
  choosing = null;
  place.replaceChildren();
}
