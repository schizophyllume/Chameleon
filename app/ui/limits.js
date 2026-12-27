// How much of the user's Claude and Codex plans is used, at the end of the list. Off until it's
// turned on in Settings.
import { button, invoke, make } from "./parts.js";
import { theme } from "./theme.js";

const place = document.getElementById("limits");
const NAMES = { claude: "Claude", codex: "Codex" };
/** Each look runs the engine for a moment. */
const EVERY = 5 * 60 * 1000;
const NEARLY = 90;

/** By engine: when it was last asked, and what it said or what went wrong. */
const known = new Map();
let shown = [];

function sayReset(seconds) {
  const date = new Date(seconds * 1000);
  const days = (date - Date.now()) / (24 * 60 * 60 * 1000);
  // A week away has the same weekday as today.
  return date.toLocaleString([], days < 1 ? { hour: "numeric", minute: "2-digit" } : days < 6 ? { weekday: "short" } : { month: "short", day: "numeric" });
}

function meter({ name, used, resets }) {
  const bar = make("i");
  bar.style.width = `${Math.min(used, 100)}%`;
  const row = make("div", used >= NEARLY ? "limit nearly" : "limit",
    make("span", "", resets ? `${name}, resets ${sayReset(resets)}` : name),
    make("b", "", `${Math.round(used)}%`), make("div", "", bar));
  if (resets) row.title = `${name}: resets ${new Date(resets * 1000).toLocaleString([], { dateStyle: "medium", timeStyle: "short" })}`;
  return row;
}

function draw() {
  const parts = shown.flatMap((kind) => {
    const { limits, wrong } = known.get(kind) ?? {};
    if (!limits && !wrong) return [];
    const inside = wrong ? [make("small", "", "Can't tell")] : limits.length ? limits.map(meter) : [make("small", "", "Nothing used")];
    const made = button("limits", () => ask(kind), make("small", "", NAMES[kind]), ...inside);
    made.title = wrong ?? "Look again";
    return [made];
  });
  place.replaceChildren(...parts);
}

async function ask(kind) {
  known.set(kind, { ...known.get(kind), at: Date.now() });
  const said = await invoke("limits", { kind }).then((limits) => ({ limits }), (error) => ({ wrong: String(error) }));
  known.set(kind, { ...said, at: Date.now() });
  draw();
}

/** `kinds` are the engines in use. */
export function lookAtLimits(kinds, running) {
  const now = theme.limits && running ? Object.keys(NAMES).filter((kind) => kinds.includes(kind)) : [];
  if (now.join() !== shown.join()) {
    shown = now;
    draw();
  }
  if (document.hidden) return;
  for (const kind of shown) if (!(Date.now() - known.get(kind)?.at < EVERY)) ask(kind);
}
