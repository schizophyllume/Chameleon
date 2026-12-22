// The user's own words for "agent" and "agents", from ~/chameleon/config.toml.
import { invoke } from "./parts.js";

export const chosen = { agent: "agent", agents: "agents" };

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
