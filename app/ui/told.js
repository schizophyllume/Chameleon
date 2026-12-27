// What an agent is told at the start of a chat, and who looks after their memory.
import { icon } from "./icons.js";
import { box, button, make, toggle } from "./parts.js";
import { refer } from "./say.js";

/** The same rule as `is_reviewed` in crates/core/src/profile.rs. */
export const isReviewed = ({ background_review, transcripts, memory, memory_addon }) =>
  background_review && transcripts && ["archive", "file"].includes(memory) && !memory_addon;

export const sayPrivate = (agent) => `They can't look back through it. Only you${isReviewed(agent) ? " and background review" : ""} can.`;

/** Background review reads the record, so it can't be on without one. */
export function reviewToggle(agent, changed) {
  const made = toggle("Background review",
    refer(agent.transcripts ? "When a chat goes quiet, a copy of them reads it and saves what they missed. Off, their memory is up to them."
      : "Needs the full record. Without it, their memory is up to them."), isReviewed(agent), changed);
  made.querySelector("input").disabled = !agent.transcripts;
  return made;
}

async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    // Linux's web view can refuse that, but allows this.
    const words = box("textarea", { value: text });
    document.body.append(words);
    words.select();
    const copied = document.execCommand("copy");
    words.remove();
    if (!copied) throw "It couldn't be copied. Select it in Plain instead.";
  }
}

/** Whose words a part is. */
function whose({ by: { who, name }, usual, can_change, tools }) {
  if (tools.length) {
    const web = tools.filter((tool) => tool.web);
    const noWeb = web.length > 0 && web.every(({ on }) => !on);
    const off = tools.filter((tool) => tool.on === false && !(noWeb && tool.web)).length;
    return [off && `${off} off`, noWeb && "No web"].filter(Boolean).join(", ") || "All on";
  }
  if (who === "engine") return `Added by ${name}, can't be changed`;
  if (who === "addon") return "From the add-on";
  if (who === "agent") return refer("Written by them");
  if (who === "user") return "Your words";
  if (usual !== null) return "Edited";
  return can_change ? "Chameleon's words" : "Chameleon's words, can't be changed";
}

/**
 * Every part, each opening to its text. `change` gets its ID and new words, or null for the usual
 * ones, and gives whether that worked. `pages` opens where a part of the user's own is changed.
 * With `live`, words count as they're typed. `time` is whether every message says when it was
 * sent, and how to change that. `tools` is which ones are off, which web ones are on, how to change
 * those, the engine, and when a change to the web ones starts.
 */
export function toldFields({ load, change, pages, problem, live, time, tools }) {
  const list = make("div", "told", make("p", "quiet waiting", "Putting it together"));
  let all = "";
  let plain = false;
  const copy = button("quiet-button", async () => {
    try {
      await copyText(all);
      copy.lastChild.textContent = "Copied";
      setTimeout(() => (copy.lastChild.textContent = "Copy system prompt"), 1500);
    } catch (error) {
      problem(error);
    }
  }, icon("copy"), "Copy system prompt");
  const view = button("quiet-button", () => {
    plain = !plain;
    view.replaceChildren(icon(plain ? "list" : "file"), plain ? "Parts" : "Plain");
    draw();
  }, icon("file"), "Plain");
  /** Which are open, by place, so a change doesn't close them. */
  const opened = new Set();
  const draw = () => load().then((parts) => {
    all = parts.map(({ id, text }) => (id === "tools" ? `# Tools\n${text}` : text.trim())).filter(Boolean).join("\n\n");
    list.replaceChildren(...(plain ? [make("pre", "all", all)] : parts.map(drawPart)));
  }, problem);
  const drawTools = (all) => {
    const isOn = (name) => all.some((tool) => tool.name === name && tool.on);
    const filesOff = ["list_folder", "read_file", "write_file", "edit_file"].some((name) => all.some((tool) => tool.name === name && !tool.on));
    const notes = [
      filesOff && isOn("run_command") && refer("They can still get to files with run_command."),
      tools.kind === "antigravity" && "Antigravity's own tools can't be turned off.",
      all.some(({ web }) => web) && refer(`They use the web without asking first, and a page can try to trick them.${tools.starts ? ` ${tools.starts}` : ""}`),
    ].filter(Boolean);
    return [...all.map(({ name, about, on, web }) => {
      if (on === null) return make("div", "", make("b", "", name), make("small", "", about));
      const made = toggle(name, about, on, async (now, input) => {
        input.disabled = true;
        // The web is off until it's turned on, and the rest are the other way around.
        const [set, one, listed] = web ? ["web", web, now] : ["tools_off", name, !now];
        const to = [...tools[set].filter((other) => other !== one), ...(listed ? [one] : [])];
        if (await tools.changed(set, to)) tools[set] = to;
        await draw();
        list.querySelector(`[data-tool="${name}"]`)?.focus();
      });
      made.querySelector("input").dataset.tool = name;
      return made;
    }), ...notes.map((note) => make("p", "quiet", note))];
  };
  const drawPart = (part, at) => {
    const inside = make("div", "stack");
    const save = async (text) => (await change(part.id, text)) && draw();
    const written = part.words ?? part.text;
    /** Words that are the usual ones aren't an edit. */
    const edited = (text) => (text.trim() === (part.usual ?? written).trim() ? null : text);
    const show = () => {
      if (part.tools.length) return inside.replaceChildren(...drawTools(part.tools));
      const page = pages[part.id];
      inside.replaceChildren(make("pre", "", part.text || "Left out"), ...(page || part.can_change || part.id === "you" ? [make("div", "answers",
        ...(page ? [button("quiet-button", page, "Change")] : []),
        ...(part.id === "you" && !page ? [make("small", "", "Change it in Settings.")] : []),
        ...(part.can_change ? [button("quiet-button", edit, "Change")] : []),
        ...(part.usual !== null ? [button("link", () => save(null), "Reset")] : []))] : []),
        ...(part.id === "date" ? [toggle("Add the date and time to every message", time.about, time.on, async (on) => {
          await time.changed(on);
          time.on = on;
          draw();
        })] : []));
    };
    const edit = () => {
      const words = box("textarea", { rows: Math.min(14, written.split("\n").length + 4), value: written, spellcheck: false });
      words.setAttribute("aria-label", part.title);
      if (live) words.addEventListener("input", () => change(part.id, edited(words.value)));
      inside.replaceChildren(words, make("small", "", part.words ? "Empty leaves it out. {date} and {time} are filled in when a chat starts." : "Empty leaves it out. It won't follow the settings any more."),
        make("div", "answers", button("main", () => save(edited(words.value)), live ? "Done" : "Save"), ...(live ? [] : [button("quiet-button", show, "Cancel")])));
      words.focus();
    };
    show();
    const fold = make("details", "", make("summary", "", icon("next"), make("span", "", make("b", "", part.by.who === "addon" ? part.title : refer(part.title)), make("small", "", whose(part)))), inside);
    fold.open = opened.has(at);
    fold.addEventListener("toggle", () => (fold.open ? opened.add(at) : opened.delete(at)));
    return fold;
  };
  draw();
  return make("div", "stack", make("div", "told-top", copy, view), list);
}
