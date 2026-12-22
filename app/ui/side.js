// The panel about one agent: how they're doing, and their settings. Clicking a setting opens it
// in place of the panel, and choosing goes back.
import { icon } from "./icons.js";
import { accessFields, box, button, choices, field, heartbeatFields, iconButton, invoke, make, modelChoices, sayTime } from "./parts.js";

const place = document.getElementById("side");
const NEXT_CHAT = "Starts with their next new chat.";
const CACHES = [
  { id: "1h", name: "1 hour", about: "Costs a little more to store, but saves more when you take breaks" },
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

const EDITORS = {
  model: (agent, save) => [
    modelChoices({
      load: () => invoke("models_for", { agent: agent.id }),
      chosen: agent.model,
      pick: (model) => save("model", model.id),
    }),
  ],
  cache: (agent, save) => [
    choices({ items: CACHES, chosen: agent.cache, label: "Cache", pick: (item) => save("cache", item.id) }),
  ],
  heartbeat(agent, save) {
    let beat = agent.heartbeat;
    return [heartbeatFields(beat, (now) => (beat = now)), button("main", () => save("heartbeat", beat), "Save")];
  },
  access(agent, save, problem) {
    let access = agent.access;
    return [accessFields(access, (now) => (access = now), problem), button("main", () => save("access", access), "Save")];
  },
  soul(agent, save, problem) {
    const words = box("textarea", { rows: 14, disabled: true });
    const user = box("input", { value: agent.user ?? "", autocomplete: "off" });
    invoke("soul", { agent: agent.id }).then((soul) => Object.assign(words, { value: soul.trim(), disabled: false }), problem);
    return [
      field("Who they are", words),
      field("What they call you", user),
      button("main", async () => {
        if (words.disabled) return;
        if (await save("user", user.value.trim() || null, true)) save("soul", words.value);
      }, "Save"),
    ];
  },
};
const TITLES = { model: "Model", cache: "Cache kept for", heartbeat: "Heartbeat", access: "What they can touch", soul: "Personality" };

export function drawSide(agent, usage, saved) {
  if (open === agent.id) return;
  const back = (setting) => {
    open = null;
    drawSide(agent, usage, saved);
    place.querySelector(`[data-setting="${setting}"]`)?.focus();
  };
  const edit = (setting) => {
    open = agent.id;
    const wrong = make("p", "wrong");
    wrong.setAttribute("role", "alert");
    wrong.hidden = true;
    const problem = (error) => {
      wrong.textContent = String(error);
      wrong.hidden = false;
    };
    const save = async (set, to, more) => {
      try {
        await invoke("change", { agent: agent.id, setting: { set, to } });
        if (more) return true;
        open = null;
        await saved();
        place.querySelector(`[data-setting="${setting}"]`)?.focus();
      } catch (error) {
        problem(error);
      }
    };
    const sheet = make("div", "sheet",
      make("div", "sheet-top", iconButton("back", "Back", () => back(setting)), make("h2", "", TITLES[setting])),
      ...EDITORS[setting](agent, save, problem), wrong);
    if (setting !== "heartbeat") sheet.append(make("p", "quiet", NEXT_CHAT));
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
  const named = exact ?? agent.model ?? "Its default";
  const isExact = exact || !["claude", "codex"].includes(agent.kind);
  const from = exact && agent.model && exact !== agent.model ? `${agent.engine}, set to “${agent.model}”`
    : isExact ? agent.engine : `${agent.engine}. The exact name shows when they next chat`;
  const beat = agent.status?.heartbeat;
  const beats = agent.heartbeat && beat
    ? `Next ${time(beat.next)}${beat.last ? `, last ${time(beat.last)}` : ""}` : "";
  const { folders, shell, ask } = agent.access;
  const count = folders.length === 1 ? "1 folder" : `${folders.length} folders`;
  const reach = [folders.length && count, shell && "commands"].filter(Boolean).join(" and ") || "Only their own things";

  const cards = [make("div", "card rows",
    row("model", "Model", named, from, agent.can_choose_model && "model"),
    row("heartbeat", "Heartbeat", agent.heartbeat ? `Every ${sayTime(agent.heartbeat.every)}` : "Off", beats, "heartbeat"),
    row("cache", "Cache kept for", agent.cache ? sayTime(agent.cache) : `${agent.engine} decides`, "", agent.cache && "cache"),
    row("ask", "Can touch", reach, reach.startsWith("Only") ? "" : ask ? "Asks you first" : "Doesn't ask first", "access"),
    row("words", "Personality", agent.user ? `Calls you ${agent.user}` : "Who they are", "", "soul"))];

  const trouble = agent.status?.problem ?? (beat?.problem && `Last heartbeat: ${beat.problem}`);
  if (trouble) cards.unshift(make("div", "card trouble", icon("problem"), make("p", "", trouble)));

  const tokens = agent.status?.tokens;
  if (tokens) {
    const all = tokens.input + tokens.output;
    const card = make("div", "card tokens",
      make("div", "tokens-top", icon("tokens"), "Lifetime tokens"),
      make("strong", "", all < 100000 ? number(all) : short(all)));
    card.querySelector("strong").title = number(all);
    if (all) {
      const parts = [["From cache", tokens.cached], ["New", tokens.input - tokens.cached], ["Written by them", tokens.output]];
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
    cards.push(card);
  }
  place.replaceChildren(...cards);
}

export function clearSide() {
  open = null;
  place.replaceChildren();
}
