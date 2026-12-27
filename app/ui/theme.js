// How the window looks. Saved to ~/chameleon/theme.toml, which can be shared.
import { icon } from "./icons.js";
import { box, button, field, invoke, make, toggle } from "./parts.js";

/** Without a colour of its own, Yes has the accent. */
const ANSWERS = { yes: "", no: "#c93636" };
const THEMES = {
  Moss: { background: "#1c2521", panel: "#131a17", text: "#e8eee6", muted: "#94a69b", accent: "#a9d46f", ...ANSWERS },
  Dark: { background: "#1f1f1f", panel: "#151515", text: "#ededed", muted: "#9c9c9c", accent: "#d0d0d0", ...ANSWERS },
  Paper: { background: "#ffffff", panel: "#edf1ea", text: "#1f2b25", muted: "#5b6b62", accent: "#2f7d5b", ...ANSWERS },
  Dusk: { background: "#262135", panel: "#1b1727", text: "#eeeaf7", muted: "#a79fc0", accent: "#f393ad", ...ANSWERS },
  Tide: { background: "#16232e", panel: "#0e1820", text: "#e6eef4", muted: "#8fa3b3", accent: "#6cc5e8", ...ANSWERS },
};
const COLOURS = { background: "Chat", panel: "Around it", text: "Text", muted: "Quiet text", accent: "Accent", yes: "Yes", no: "No" };
const BLACK = "#0c0f0d";

export let theme;
const colour = (part) => theme[part] || theme.accent;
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
  for (const name of Object.keys(COLOURS)) set(`--${name}`, colour(name));
  for (const name of ["accent", "yes", "no"]) set(`--on-${name}`, readableOn(colour(name)));
  // For what the system draws, such as scrollbars and open lists.
  set("color-scheme", readableOn(theme.background) === BLACK ? "light" : "dark");
  set("--corners", `${theme.corners}px`);
  set("--text-size", `${theme.text_size}px`);
  const font = (name, rest) => (name ? `${JSON.stringify(name)}, ${rest}` : rest);
  set("--font", font(theme.font, "Figtree, system-ui, sans-serif"));
  set("--code-font", font(theme.code_font, "ui-monospace, monospace"));
}

export function change(values, problem) {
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

const preset = () => Object.keys(THEMES).find((name) =>
  Object.keys(COLOURS).every((part) => theme[part] === THEMES[name][part]));
/** The user's own colours, so trying a ready-made look doesn't lose them. */
let own;

/** Little windows to pick a look from. The last is the user's own, and opens the colours. */
export function themeCards(problem) {
  let custom = !preset();
  const cards = make("div", "themes");
  const swatches = make("div", "swatches");
  const card = (name, colours, chosen, choose) => {
    const inside = colours ? [make("i"), make("i"), make("i"), make("i")] : [icon("look")];
    const made = button("theme", () => {
      choose();
      draw();
      cards.querySelector('[aria-pressed="true"]').focus();
    }, make("span", colours ? "tiny" : "tiny blank", ...inside), make("span", "", name));
    for (const [part, colour] of Object.entries(colours ?? {})) made.style.setProperty(`--t-${part}`, colour);
    made.setAttribute("aria-pressed", chosen);
    return made;
  };
  const drawCards = () => {
    if (custom) own = Object.fromEntries(Object.keys(COLOURS).map((part) => [part, theme[part]]));
    cards.replaceChildren(
      ...Object.entries(THEMES).map(([name, colours]) => card(name, colours, !custom && preset() === name, () => {
        custom = false;
        change(colours, problem);
      })),
      card("Custom", own, custom, () => {
        custom = true;
        if (own) change(own, problem);
      }));
  };
  const draw = () => {
    drawCards();
    swatches.hidden = !custom;
    swatches.replaceChildren(...Object.entries(COLOURS).map(([part, label]) => {
      const input = box("input", { type: "color", name: part, value: colour(part) });
      input.addEventListener("input", () => {
        const same = part === "yes" && input.value === theme.accent;
        change({ [part]: same ? "" : input.value }, problem);
        swatches.querySelector('[name="yes"]').value = colour("yes");
        drawCards();
      });
      return make("label", "swatch", input, make("span", "", label));
    }));
  };
  draw();
  return make("div", "stack", cards, swatches);
}

/** Rounded or sharp, for the wizard. Settings has every size between. */
export function cornerCards(problem) {
  const cards = make("div", "corners");
  const draw = () => cards.replaceChildren(...[["Rounded", 14], ["Sharp", 0]].map(([name, size]) => {
    const made = button("corner", () => {
      change({ corners: size }, problem);
      draw();
      cards.querySelector('[aria-pressed="true"]')?.focus();
    }, name);
    made.style.setProperty("--size", `${size}px`);
    made.setAttribute("aria-pressed", theme.corners > 0 === size > 0);
    return made;
  }));
  draw();
  return cards;
}

function slider(name, label, min, max, problem) {
  const input = box("input", { type: "range", min, max, value: theme[name] });
  const size = make("output");
  const draw = () => {
    size.textContent = `${input.value} px`;
    input.style.setProperty("--filled", `${((input.value - min) / (max - min)) * 100}%`);
  };
  draw();
  input.addEventListener("input", () => {
    draw();
    change({ [name]: Number(input.value) }, problem);
  });
  const made = field(label, input);
  made.firstChild.append(size);
  return made;
}

/** The fonts, from every one on this computer, and the text size. */
export function fontFields(problem) {
  const list = (name, label, usual) => {
    const select = box("select");
    if (name === "code_font") select.style.fontFamily = "var(--code-font)";
    select.append(new Option(usual, ""), ...(theme[name] ? [new Option(theme[name], theme[name])] : []));
    select.value = theme[name];
    select.addEventListener("change", () => change({ [name]: select.value }, problem));
    fonts().then((names) => {
      select.replaceChildren(new Option(usual, ""), ...names.map((font) => new Option(font, font)));
      select.value = theme[name];
    }, problem);
    return field(label, select);
  };
  return make("div", "stack",
    make("div", "pair", list("font", "Font", "Figtree"), list("code_font", "Font for code", "Your system's")),
    slider("text_size", "Text size", 12, 22, problem));
}

/** Everything about the look, for Settings. */
export function lookSettings(problem, changed) {
  const place = make("div", "stack", themeCards(problem), slider("corners", "Corners", 0, 26, problem), fontFields(problem),
    toggle("Show usage limits", "How much of your Claude and Codex plans is used, at the bottom left.", theme.limits, (limits) => {
      change({ limits }, problem);
      changed();
    }));
  if (!mistake) return place;
  return make("div", "stack", make("p", "wrong", "Changes here won't be saved until your theme.toml is fixed."), place);
}

let known;
const fonts = () => (known ??= invoke("fonts"));
