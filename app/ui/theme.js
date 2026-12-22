// How the window looks. Saved to ~/chameleon/theme.toml, which can be shared.
import { box, field, invoke, make } from "./parts.js";

const THEMES = {
  Moss: { background: "#1c2521", panel: "#131a17", text: "#e8eee6", muted: "#94a69b", accent: "#a9d46f" },
  Paper: { background: "#ffffff", panel: "#edf1ea", text: "#1f2b25", muted: "#5b6b62", accent: "#2f7d5b" },
  Dusk: { background: "#262135", panel: "#1b1727", text: "#eeeaf7", muted: "#a79fc0", accent: "#f393ad" },
  Tide: { background: "#16232e", panel: "#0e1820", text: "#e6eef4", muted: "#8fa3b3", accent: "#6cc5e8" },
};
const COLOURS = { background: "Chat", panel: "Around it", text: "Text", muted: "Quiet text", accent: "Accent" };
const BLACK = "#0c0f0d";

export let theme;
/** A mistake in the user's file. Saving would replace what they're in the middle of fixing. */
let mistake;
let saving;

/** Black or white, whichever is easier to read on this colour. */
function readableOn(colour) {
  const [r, g, b] = [1, 3, 5].map((at) => {
    const value = parseInt(colour.slice(at, at + 2), 16) / 255;
    return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.18 ? BLACK : "#ffffff";
}

function apply() {
  const set = (name, value) => document.documentElement.style.setProperty(name, value);
  for (const name of Object.keys(COLOURS)) set(`--${name}`, theme[name]);
  set("--on-accent", readableOn(theme.accent));
  // For what the system draws, such as scrollbars and open lists.
  set("color-scheme", readableOn(theme.background) === BLACK ? "light" : "dark");
  set("--corners", `${theme.corners}px`);
  set("--text-size", `${theme.text_size}px`);
  const font = (name, rest) => (name ? `${JSON.stringify(name)}, ${rest}` : rest);
  set("--font", font(theme.font, "Figtree, system-ui, sans-serif"));
  set("--code-font", font(theme.code_font, "ui-monospace, monospace"));
}

function change(values, problem) {
  Object.assign(theme, values);
  apply();
  if (mistake) return;
  clearTimeout(saving);
  // Dragging a slider changes it many times a second.
  saving = setTimeout(() => invoke("save_theme", { theme }).catch(problem), 300);
}

export async function loadTheme() {
  try {
    theme = await invoke("theme");
  } catch (error) {
    mistake = error;
    theme = await invoke("default_theme");
  }
  apply();
  return mistake && `Your theme has a mistake in it, so this is the usual look. ${mistake}`;
}

/** Little windows to pick a look from. */
export function themeCards(problem, changed = () => {}) {
  const cards = make("div", "themes");
  const draw = () => cards.replaceChildren(...Object.entries(THEMES).map(([name, colours]) => {
    const card = make("button", "theme", make("span", "tiny", make("i"), make("i"), make("i"), make("i")), make("span", "", name));
    card.type = "button";
    for (const [part, colour] of Object.entries(colours)) card.style.setProperty(`--t-${part}`, colour);
    card.setAttribute("aria-pressed", Object.keys(colours).every((part) => theme[part] === colours[part]));
    card.addEventListener("click", () => {
      change(colours, problem);
      draw();
      changed();
      cards.querySelector('[aria-pressed="true"]')?.focus();
    });
    return card;
  }));
  draw();
  return cards;
}

/** Everything about the look, for Settings. */
export function lookSettings(problem) {
  const place = make("div", "stack");
  const colour = (name) => {
    const input = box("input", { type: "color", value: theme[name] });
    input.addEventListener("input", () => change({ [name]: input.value }, problem));
    return make("label", "swatch", input, make("span", "", COLOURS[name]));
  };
  const slider = (name, label, min, max) => {
    const input = box("input", { type: "range", min, max, value: theme[name] });
    input.addEventListener("input", () => change({ [name]: Number(input.value) }, problem));
    return field(label, input);
  };
  const fontList = (name, label, usual) => {
    const select = box("select");
    select.append(new Option(usual, ""), ...(theme[name] ? [new Option(theme[name], theme[name])] : []));
    select.value = theme[name];
    select.addEventListener("change", () => change({ [name]: select.value }, problem));
    fonts().then((names) => {
      select.replaceChildren(new Option(usual, ""), ...names.map((font) => new Option(font, font)));
      select.value = theme[name];
    }, problem);
    return field(label, select);
  };
  const draw = () => place.replaceChildren(
    themeCards(problem, draw),
    make("div", "swatches", ...Object.keys(COLOURS).map(colour)),
    make("div", "pair", slider("corners", "Corners", 0, 26), slider("text_size", "Text size", 12, 22)),
    make("div", "pair", fontList("font", "Font", "Figtree"), fontList("code_font", "Font for code", "Your system's")),
  );
  draw();
  if (mistake) place.prepend(make("p", "wrong", "Changes here won't be saved until your theme.toml is fixed."));
  return place;
}

let known;
const fonts = () => (known ??= invoke("fonts"));
