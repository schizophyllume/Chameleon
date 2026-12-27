// How the window talks about an agent: the user's own words for "agent" and "agents", from
// ~/chameleon/config.toml, and the agent's pronouns.
import { invoke } from "./parts.js";

export const chosen = { agent: "agent", agents: "agents", user: "user" };

export async function loadWords() {
  Object.assign(chosen, await invoke("their_words"));
}

/** Puts their words into something the window says. The same rules as `Words` in config.rs. */
export function say(text) {
  return text.replace(/\b(an )?(agents?)\b/gi, (_, article, found) => {
    let word = /s$/i.test(found) ? chosen.agents : chosen.agent;
    const start = article ?? found;
    const first = article ? (/^[aeiou]/i.test(word) ? "an " : "a ") : "";
    const whole = first + word;
    return /^[A-Z]/.test(start) ? whole[0].toUpperCase() + whole.slice(1) : whole;
  });
}

const PRONOUNS = {
  she: ["she", "her", "her", "hers", "herself"],
  he: ["he", "him", "his", "his", "himself"],
  it: ["it", "it", "its", "its", "itself"],
  xe: ["xe", "xem", "xyr", "xyrs", "xemself"],
  ze: ["ze", "hir", "hir", "hirs", "hirself"],
  ey: ["ey", "em", "eir", "eirs", "emself"],
  fae: ["fae", "faer", "faer", "faers", "faerself"],
};
/** What each verb after "they" turns into. One that isn't here stays the same, so add any that a new sentence needs. */
const VERBS = {
  are: "is", "aren't": "isn't", have: "has", "haven't": "hasn't", do: "does", "don't": "doesn't",
  ask: "asks", call: "calls", choose: "chooses", go: "goes", hear: "hears", keep: "keeps", know: "knows", leave: "leaves", like: "likes",
  listen: "listens", make: "makes", mention: "mentions", need: "needs", open: "opens", read: "reads", remember: "remembers", run: "runs", say: "says",
  search: "searches", see: "sees", show: "shows", stay: "stays", touch: "touches", want: "wants", write: "writes",
};

/** The five forms, or null for "they". */
function forms(pronouns) {
  const said = (pronouns ?? "").toLowerCase().split("/").map((one) => one.trim()).filter(Boolean);
  // "she/they" is two sets, and the first one will do.
  const known = PRONOUNS[said[0]];
  if (said[0] === "they" || (said.length < 3 && !known) || said.some((one) => /\s/.test(one))) return null;
  if (said.length < 3 || (known && (said[1] === "they" || said[1] in PRONOUNS))) return known;
  const [they, them, their, theirs = `${their}s`, themselves = `${them}self`] = said;
  return [they, them, their, theirs, themselves];
}

let now = null;
/** Whoever the window is about. */
export const speakOf = (pronouns) => (now = forms(pronouns));

/** Puts an agent's pronouns into words written with "they". Leave it out where "they" is anyone else. */
export function refer(text, pronouns) {
  const set = pronouns === undefined ? now : forms(pronouns);
  if (!set) return text;
  const [they, them, their, theirs, themselves] = set;
  const like = (old, word) => (/^[A-Z]/.test(old) ? word[0].toUpperCase() + word.slice(1) : word);
  return text
    .replace(/\b(are|aren't|have|haven't|do|don't|can|could|should|will) (they)\b/gi, (_, verb) => `${like(verb, VERBS[verb.toLowerCase()] ?? verb)} ${they}`)
    .replace(/\b(they)('re|'ve)?\b( always| never| only)?(?: ([a-z']+))?/gi, (_, old, short, often = "", verb) =>
      like(old, they) + (short ? "'s" : "") + often + (verb ? ` ${short ? verb : VERBS[verb] ?? verb}` : ""))
    .replace(/\b(themselves|theirs|their|them)\b/gi, (old) => like(old, { themselves, theirs, their, them }[old.toLowerCase()]));
}

/** The same for a list of choices. */
export const referAll = (items) => items.map((item) => ({ ...item, name: refer(item.name), about: refer(item.about ?? "") }));
