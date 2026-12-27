// The Projects tab: the user's folders, and the Claude Code and Codex sessions in them.
import { Chat, fileName } from "./chat.js";
import { icon } from "./icons.js";
import { button, choices, iconButton, invoke, make, modelChoices } from "./parts.js";
import { say } from "./say.js";
import { setUp } from "./setup.js";
import { askInBox, contextCard, tokensCard } from "./side.js";

const $ = (id) => document.getElementById(id);

const CODERS = { claude: ["Claude Code", "spark"], codex: ["Codex", "code"] };
/** What they can do without asking. The engine holds them to it, not Chameleon. */
const FREEDOMS = {
  look: { name: "Ask first", icon: "look2", claude: "Before changing files or running commands.", codex: "Before changing files. Commands can only read." },
  edit: { name: "Edit freely", icon: "edit", claude: "Changes files in the folder. Asks before commands.", codex: "Changes files and runs commands in the folder. Asks to go outside it or online." },
  safe: { name: "Ask about risky ones", icon: "ask", claude: "Claude Code's own check decides. It can miss things." },
  all: { name: "Never ask", icon: "loose", claude: "Anything you can do, they can.", codex: "Anything you can do, they can." },
};
const freedoms = (engine) => Object.entries(FREEDOMS).filter(([, one]) => one[engine])
  .map(([id, one]) => ({ id, name: one.name, icon: one.icon, about: one[engine] }));
const modelsOf = (engine) => () => invoke("models", { engine: { kind: engine }, key: "" });

/** Every project, or null while they're off. */
let projects = null;
/** What's on screen: a project's ID, and a session's unless it's a new one. */
let at = null;
let tools;
/** By project and session, or only by project for one that hasn't started. */
const chats = new Map();
const key = (project, session) => `${project}/${session ?? ""}`;

const project = () => projects?.find(({ id }) => id === at?.project);
const session = () => project()?.sessions.find(({ id }) => id === at.session);

/** The first message makes the session. Until then, this asks how to run it. */
class NewSession extends Chat {
  constructor({ id, how }) {
    super({ who: null, name: CODERS[how.engine][0], transcripts: true }, tools);
    Object.assign(this, { project: id, how: { ...how } });
  }

  greet() {
    if (this.hello.childElementCount) return;
    this.hello.className = "hello setup";
    const body = make("div", "stack");
    const save = () => invoke("change_project", { project: this.project, how: this.how }).catch(tools.problem);
    const draw = () => {
      const { engine } = this.how;
      const chips = make("div", "chips", ...Object.entries(CODERS).map(([id, [name, picture]]) => {
        const chip = button("chip", () => {
          const freedom = FREEDOMS[this.how.freedom][id] ? this.how.freedom : "edit";
          this.how = { engine: id, freedom };
          save();
          this.name = name;
          draw();
          body.querySelector('.chip[aria-pressed="true"]').focus();
        }, icon(picture), name);
        chip.setAttribute("aria-pressed", id === engine);
        return chip;
      }));
      const needs = make("div");
      const [name] = CODERS[engine];
      invoke("need", { part: engine }).then((need) => {
        if (need) needs.replaceChildren(setUp({ part: engine, name, need, changed() {} }));
      }, tools.problem);
      const summary = make("summary");
      const sayModel = (model) => summary.replaceChildren(icon("next"), model ? `Model: ${model}` : "Model: its usual one");
      sayModel(this.how.model);
      const model = make("details", "fold", summary);
      model.addEventListener("toggle", async () => {
        if (!model.open || model.childElementCount > 1) return;
        const load = modelsOf(engine)();
        model.append(modelChoices({
          load: () => load, chosen: this.how.model,
          pick: ({ id, name }) => {
            this.how.model = id || undefined;
            save();
            sayModel(name ?? id);
          },
        }));
        // They open below the bottom of the page.
        await load.catch(() => {});
        requestAnimationFrame(() => summary.scrollIntoView({ block: "start" }));
      });
      body.replaceChildren(chips, needs, choices({
        items: freedoms(engine), chosen: this.how.freedom, label: "What they can do", pick: ({ id }) => {
          this.how.freedom = id;
          save();
        },
      }), model, make("small", "", say("Saved for new sessions here, including ones your agents start.")));
    };
    draw();
    this.hello.replaceChildren(body);
  }

  async send(text, files) {
    if (!this.who) {
      try {
        const id = await invoke("start_session", { project: this.project, how: this.how, said: text || fileName(files[0]) });
        this.who = { project: this.project, session: id };
        chats.delete(key(this.project));
        chats.set(key(this.project, id), this);
        if (at?.project === this.project && !at.session) at = { ...this.who };
        await tools.look();
      } catch (error) {
        tools.problem(error);
        return false;
      }
    }
    return super.send(text, files);
  }
}

/** `drawn` draws the window again, `look` finds out what's changed, and `problem` shows an error. */
export function setTools(given) {
  tools = { ...given, changed: given.draw };
}

/** Takes in what the overview says. Whether there's anything to show. */
export function setProjects(found) {
  if (found?.Err) {
    tools.problem(found.Err);
    return true;
  }
  projects = found?.Ok ?? null;
  // Deleted, here or in another window.
  if (at && !project()) at = null;
  if (at?.session && !session()) at = { project: at.project };
  return Boolean(projects);
}

export const projectChat = () => at && chats.get(key(at.project, at.session));

/** For when the tab opens: where the user left off, or their first project. */
export const openLast = () => (at || !projects?.length ? tools.arrive() : openProject(projects[0].id));

export async function openProject(id, sessionId) {
  tools.leave();
  at = { project: id, session: sessionId };
  const now = key(id, sessionId);
  if (!chats.has(now)) {
    const it = session();
    chats.set(now, it
      ? new Chat({ who: { project: id, session: sessionId }, name: CODERS[it.how.engine][0], transcripts: true }, tools)
      : new NewSession(project()));
  }
  await tools.arrive();
}

export async function addProject() {
  try {
    const folder = await window.__TAURI__.dialog.open({ directory: true });
    if (!folder) return;
    const id = await invoke("add_project", { folder });
    await tools.look();
    await openProject(id);
  } catch (error) {
    tools.problem(error);
  }
}

/** Whether a session somewhere is waiting for the user. */
export const isAsking = () => Boolean(projects?.some(({ sessions }) => sessions.some(({ status }) => status?.asks)));

function doing({ id, status, started }, projectId) {
  // An open chat hears about it first.
  const chat = chats.get(key(projectId, id));
  const live = chat?.connected;
  if (live ? chat.asks.size : status?.asks) return ["asking", "Has a question"];
  if (live ? chat.replying : status?.state === "replying") return ["replying", "Working"];
  if (status?.problem) return ["trouble", "Needs a look"];
  const when = new Date(started * 1000);
  const today = when.toDateString() === new Date().toDateString();
  return ["", today ? when.toLocaleTimeString([], { timeStyle: "short" }) : when.toLocaleDateString([], { dateStyle: "medium" })];
}

export function drawProjects(place) {
  const focused = place.contains(document.activeElement) && document.activeElement.dataset.at;
  const row = (it, name, title, act, ...inside) => {
    const made = button(name, act, ...inside);
    made.title = title;
    made.dataset.at = it;
    made.setAttribute("aria-current", it === (at && key(at.project, at.session)));
    return made;
  };
  place.replaceChildren(...(projects ?? []).flatMap(({ id, name, folder, missing, sessions }) => [
    row(key(id), "nav-row project", `New session in ${folder}`, () => openProject(id), icon(missing ? "problem" : "folder"), make("span", "", name), icon("plus")),
    ...sessions.map((one) => {
      const [state, words] = doing(one, id);
      return row(key(id, one.id), "nav-row session", `${one.title}: ${words}`, () => openProject(id, one.id),
        make("i", state), icon("chat"), make("span", "", make("b", "", one.title), make("small", "", words)));
    }),
  ]));
  if (focused) place.querySelector(`[data-at="${CSS.escape(focused)}"]`)?.focus();
}

const nobody = make("div", "nobody", make("p", "", "Pick a folder, and Claude Code or Codex works in it."),
  button("main", addProject, icon("folderPlus"), "Add a project"));

/** The header, the chat and the side panel. */
export function drawProject() {
  const chat = projectChat();
  const here = project();
  const it = session();
  $("composer").hidden = !chat;
  $("sleeping").hidden = true;
  $("header-face").replaceChildren(...(it ? [make("span", "badge", icon(CODERS[it.how.engine][1]))] : []));
  $("name").textContent = it?.title ?? here?.name ?? "Projects";
  $("doing").textContent = it ? [CODERS[it.how.engine][0], doing(it, here.id)[1]].join(" · ") : here ? "New session" : "";
  if (!chat) {
    $("log").replaceChildren(nobody);
    return drawAbout();
  }
  $("words").placeholder = it ? `Message ${chat.name}` : "What should they do?";
  chat.open();
  drawAbout(here, it, chat);
}

/** What the side panel was last drawn from, and what was drawn. The agents tab shares the panel. */
let drawn = {};
function drawAbout(here, it, chat) {
  const usage = chat?.usage;
  const now = JSON.stringify([here?.id, it, usage]);
  if (now === drawn.from && drawn.card && drawn.card === $("side").lastElementChild) return;
  if (!here) return $("side").replaceChildren();
  const fact = (picture, label, value, more, act) => {
    const inside = [icon(picture), make("span", "", make("small", "", label), make("b", "", value), ...(more ? [make("small", "", more)] : []))];
    return act ? button("row", act, ...inside, icon("next")) : make("div", "row", ...inside);
  };
  const rows = make("div", "card rows");
  const cards = [rows];
  if (it) {
    const { engine, model, freedom } = it.how;
    const free = FREEDOMS[freedom];
    rows.append(
      fact("model", "Model", it.status?.model ?? model ?? "Its usual one", CODERS[engine][0], () => changeModel(here, it)),
      fact(free.icon, "Can do", free.name, `${CODERS[engine][0]} holds them to it`, () => changeFreedom(here, it)));
    // Antigravity doesn't say how full the chat is.
    if (it.status && engine !== "antigravity") cards.push(contextCard(it.status.context));
    if (it.status) cards.push(tokensCard(it.status.tokens, usage));
  }
  rows.append(fact("folder", "Folder", here.name, here.folder));
  cards.push(it
    ? button("row manage", () => sureToDrop(here, it), icon("remove"), make("b", "", "Delete this session"), icon("next"))
    : button("row manage", () => sureToDrop(here), icon("remove"), make("b", "", "Take this project away"), icon("next")));
  if (it?.status?.allowed?.length) cards.unshift(make("div", "card rows", chat.allowed(it.status.allowed)));
  if (it?.status?.problem) cards.unshift(make("div", "card warning", icon("problem"), make("p", "", it.status.problem)));
  $("side").replaceChildren(...cards);
  drawn = { from: now, card: cards.at(-1) };
}

const closeBox = () => {
  const close = iconButton("close", "Close", () => $("sure").close());
  close.classList.add("dialog-close");
  return close;
};

function changing(here, it, title, draw) {
  const save = async (more) => {
    try {
      await invoke("change_session", { project: here.id, session: it.id, how: { ...it.how, ...more } });
      $("sure").close();
      await tools.look();
    } catch (error) {
      tools.problem(error);
    }
  };
  askInBox(title, closeBox(), make("div", "stack", draw(save), make("small", "", "From your next message.")));
}

const changeModel = (here, it) => changing(here, it, "Model", (save) =>
  modelChoices({ load: modelsOf(it.how.engine), chosen: it.how.model, pick: ({ id }) => save({ model: id }), save: "Use it" }));

const changeFreedom = (here, it) => changing(here, it, "What they can do", (save) =>
  choices({ items: freedoms(it.how.engine), chosen: it.how.freedom, label: "What they can do", pick: ({ id }) => save({ freedom: id }) }));

function sureToDrop(here, it) {
  const wrong = make("p", "wrong");
  wrong.setAttribute("role", "alert");
  wrong.hidden = true;
  const keep = button("quiet-button", () => $("sure").close(), "Keep it");
  const go = button("no", async () => {
    go.disabled = keep.disabled = true;
    try {
      await invoke("drop_work", { project: here.id, session: it?.id ?? null });
      for (const old of chats.keys()) if (it ? old === key(here.id, it.id) : old.startsWith(key(here.id))) chats.delete(old);
      $("sure").close();
      await tools.look();
      const next = it ? here.id : projects?.[0]?.id;
      if (next) await openProject(next);
    } catch (error) {
      wrong.textContent = String(error);
      wrong.hidden = false;
      go.disabled = keep.disabled = false;
    }
  }, icon("remove"), it ? "Delete" : "Take it away");
  askInBox(it ? "Delete this session?" : `Take ${here.name} away?`,
    make("p", "", make("b", "", it ? "What was said here goes. " : "What was said in its sessions goes. "),
      `The folder stays, and so does ${it ? `${CODERS[it.how.engine][0]}'s` : "Claude Code's or Codex's"} own copy.`),
    wrong, make("div", "answers", go, keep));
  keep.focus();
}
