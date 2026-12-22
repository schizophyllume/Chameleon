// The window: who's here, the open chat, and staying up to date. Everything else has its own file.
import { Chat, fileName } from "./chat.js";
import { icon } from "./icons.js";
import { button, face, iconButton, invoke, make } from "./parts.js";
import { drawPrograms } from "./programs.js";
import { loadWords, refer, say, speakOf } from "./say.js";
import { openSettings } from "./settings.js";
import { clearSide, closeSetting, drawSide } from "./side.js";
import { offerUpdates } from "./setup.js";
import { loadTheme } from "./theme.js";
import { openWizard } from "./wizard.js";

const $ = (id) => document.getElementById(id);

/** Everyone, from the last overview. */
let agents = [];
let running = false;
/** Whether the questions that are only asked once have been. */
let set_up = false;
/** The user's programs, or why they can't be listed. */
let programs = { Ok: [] };
/** The ID of whoever is on screen. */
let current;
/** By ID. Chats are kept while the window is open. */
const chats = new Map();
const pictures = new Map();

const chat = () => chats.get(current);
/** Whether there's someone to talk to. */
const isHere = (agent) => !agent.broken && (!agent.asleep || Boolean(agent.status));
const find = (id) => agents.find((agent) => agent.id === id);

// The banner, for what goes wrong

const banner = make("span");
const startButton = button("main", async () => {
  startButton.disabled = true;
  await start();
  startButton.disabled = false;
}, "Start it");
$("banner").append(icon("problem"), banner, startButton, iconButton("close", "Hide this", () => ($("banner").hidden = true)));

function problem(error) {
  banner.textContent = String(error);
  startButton.hidden = running;
  $("banner").hidden = false;
}

// Who's here

const STATES = { asleep: "Resting", ready: "Here", replying: "Replying" };

function doing(agent) {
  if (agent.broken || agent.status?.problem) return ["trouble", "Needs a look"];
  if (agent.status?.asks) return ["asking", "Has a question"];
  const state = agent.status?.state;
  if (agent.asleep) return state === "replying" ? ["replying", "Falling asleep"] : ["sleeping", "Asleep"];
  return [state ?? "off", STATES[state] ?? "Off"];
}

async function loadPicture(id) {
  if (pictures.has(id)) return;
  pictures.set(id, null);
  const picture = await invoke("picture", { agent: id }).catch(problem);
  if (!picture) return;
  pictures.set(id, picture);
  draw();
}

function drawAgents() {
  // Drawing again mustn't take the keyboard away from someone moving through the list.
  const focused = $("agents").contains(document.activeElement) && document.activeElement.dataset.id;
  $("agents").replaceChildren(...agents.map((agent) => {
    if (!agent.broken) loadPicture(agent.id);
    const [state, words] = doing(agent);
    const picture = make("span", `with-dot ${state}`, face(agent.name, pictures.get(agent.id)), make("i"));
    const row = button("agent", () => choose(agent.id), picture, make("span", "", make("b", "", agent.name), make("small", "", words)));
    row.title = `${agent.name}: ${words}`;
    row.dataset.id = agent.id;
    row.setAttribute("aria-current", agent.id === current);
    return row;
  }));
  if (focused) $("agents").querySelector(`[data-id="${CSS.escape(focused)}"]`)?.focus();
}

function drawNavEnd() {
  const row = (name, label, act) => {
    const made = button("nav-row", act, icon(name), make("span", "", label));
    made.title = label;
    return made;
  };
  $("nav-end").replaceChildren(
    row("plus", say("New agent"), newAgent),
    row("settings", "Settings", () => openSettings(settingsChanged)));
}

function settingsChanged() {
  drawNavEnd();
  draw();
  look();
}

// The open chat

const fresh = iconButton("fresh", "Start a new chat", async () => {
  await chat().startAgain();
  draw();
  $("words").focus();
});
const panel = iconButton("panel", "Show or hide the side panel", () => showSide($("side").hidden));
$("header-buttons").append(fresh, panel);

const attach = iconButton("attach", "Give them a file", async () => {
  const talk = chat();
  const files = await window.__TAURI__.dialog.open({ multiple: true }).catch(problem);
  talk.files.push(...(files ?? []));
  draw();
});
const stop = iconButton("stop", "Stop", () => chat().do({ do: "interrupt" }));
const send = iconButton("send", "Send", sendMessage);
attach.id = "attach";
stop.id = "stop";
send.id = "send";
$("composer").append(attach, stop, send);

async function sendMessage() {
  const talk = chat();
  const text = $("words").value.trim();
  if (!talk || !running || (!text && !talk.files.length)) return;
  const files = talk.files;
  // Emptied first, so pressing Enter twice can't send it twice.
  talk.files = [];
  $("words").value = "";
  if (!(await talk.send(text, files))) {
    talk.files = files;
    if (talk === chat()) $("words").value ||= text;
    else talk.draft ||= text;
  }
  grow();
  draw();
}

$("composer").addEventListener("submit", (event) => event.preventDefault());
$("words").addEventListener("input", () => {
  grow();
  drawComposer();
});
$("words").addEventListener("keydown", (event) => {
  // Enter also finishes a word in Japanese, Chinese and Korean typing.
  if (event.key !== "Enter" || event.shiftKey || event.isComposing) return;
  event.preventDefault();
  sendMessage();
});

function grow() {
  $("words").style.height = "auto";
  $("words").style.height = `${$("words").scrollHeight}px`;
}

function drawComposer() {
  const talk = chat();
  const empty = !$("words").value.trim() && !talk?.files.length;
  stop.hidden = !talk?.replying;
  send.hidden = !stop.hidden && empty;
  send.disabled = !running || empty;
}

function drawFiles() {
  $("files").replaceChildren(...(chat()?.files ?? []).map((file, at) =>
    make("li", "given", icon("file"), fileName(file), iconButton("close", `Don't give ${fileName(file)}`, () => {
      chat().files.splice(at, 1);
      draw();
    }))));
}

function drawChat() {
  const agent = find(current);
  const usable = Boolean(agent) && !agent.broken;
  $("composer").hidden = !usable || agent.asleep;
  $("header-buttons").hidden = !usable;
  fresh.hidden = Boolean(agent?.asleep);
  $("sleeping").hidden = !usable || !agent.asleep || Boolean(agent.status);
  $("header-face").replaceChildren(...(agent ? [face(agent.name, pictures.get(agent.id))] : []));
  $("name").textContent = agent?.name ?? "";
  $("doing").textContent = agent ? agent.broken ?? doing(agent)[1] : "";
  if (!usable) {
    clearSide();
    $("log").replaceChildren();
    return;
  }
  $("words").placeholder = `Message ${agent.name}`;
  // They can choose these while the chat is open.
  Object.assign(chat(), { name: agent.name, pronouns: agent.pronouns });
  // Behind the wizard, it's about someone else.
  if (!$("home").hidden) speakOf(agent.pronouns);
  attach.title = refer("Give them a file");
  attach.setAttribute("aria-label", attach.title);
  chat().open(pictures.get(agent.id));
  drawSide(agent, chat().usage, async () => {
    await look();
    // Even if nothing changed, the setting they had open should close.
    draw();
  });
}

function draw() {
  drawAgents();
  drawPrograms(programs, running, look, problem, () => openSettings(settingsChanged, "Programs"));
  drawChat();
  drawFiles();
  drawComposer();
}

const wakeButton = button("main", async () => {
  wakeButton.disabled = true;
  await invoke("change", { agent: current, setting: { set: "asleep", to: false } }).catch(problem);
  await look();
  wakeButton.disabled = false;
  $("words").focus();
}, icon("wake"), "Wake up");
$("sleeping").append(wakeButton);

async function choose(id) {
  if (chat()) chat().draft = $("words").value;
  current = id;
  closeSetting();
  const agent = find(id);
  if (!chats.has(id)) chats.set(id, new Chat(agent, { problem, changed: () => id === current && draw() }));
  $("words").value = chat().draft;
  draw();
  grow();
  chat().toEnd();
  if (running && isHere(agent)) await chat().connect();
  $("words").focus();
}

/** Shows someone and says something to them. */
async function tell(id, text) {
  await choose(id);
  if (text) await chat().send(text, []);
}
addEventListener("open-agent", async ({ detail: { id, say } }) => {
  await look();
  await tell(id, say);
});

addEventListener("agent-deleted", async ({ detail: id }) => {
  // Someone new can have the same name.
  chats.delete(id);
  pictures.delete(id);
  await look();
  if (!agents.length) newAgent();
});

function showSide(shown) {
  $("side").hidden = !shown;
  panel.setAttribute("aria-expanded", shown);
}
// In a small window it covers the chat, so it only opens when it's asked for.
const small = matchMedia("(max-width: 860px)");
small.addEventListener("change", () => showSide(!small.matches));
showSide(!small.matches);

// Making someone new

function newAgent() {
  $("home").hidden = true;
  openWizard({
    first: !set_up,
    async made({ agent, helpers }) {
      $("home").hidden = false;
      drawNavEnd();
      await look();
      for (const { id, say } of helpers) await tell(id, say);
      await choose(helpers[0]?.id ?? agent);
    },
    cancel() {
      $("home").hidden = false;
      draw();
    },
  });
}

// Staying up to date

async function start() {
  try {
    await invoke("start");
    $("banner").hidden = true;
  } catch (error) {
    problem(error);
  }
  await refresh();
}

let opened = false;
/** Looks, and the first time that works, shows someone or helps make them. */
async function refresh() {
  if (!(await look()) || opened) return;
  opened = true;
  if (!agents.length) return newAgent();
  $("home").hidden = false;
  await choose(agents[0].id);
}

let seen;
/** Whether it could find out who's here. */
async function look() {
  try {
    const overview = await invoke("overview");
    const was = running;
    ({ running, set_up, agents, programs } = overview);
    // Whoever's asleep goes last.
    agents.sort((a, b) => a.asleep - b.asleep);
    if (running && !was) $("banner").hidden = true;
    if (!running && was) problem("Chameleon stopped, so nobody can answer.");
    if (current && !find(current)) {
      // A helper that's done, most likely.
      chats.delete(current);
      current = undefined;
      if (agents.length) await choose(agents[0].id);
    }
    // Only when something changed, so selecting text and screen readers aren't disturbed.
    const now = JSON.stringify(overview);
    if (now !== seen) draw();
    seen = now;
    if (running && current && isHere(find(current))) await chat().connect();
    // In the wizard, the model page offers it.
    if (!$("home").hidden) offerUpdates($("updates"), agents.map((agent) => agent.kind));
    return true;
  } catch (error) {
    problem(error);
    return false;
  }
}

const wrongTheme = await loadTheme();
const wrongWords = await loadWords().then(() => undefined, String);
drawNavEnd();
await start();
if (wrongTheme ?? wrongWords) problem(wrongTheme ?? wrongWords);
setInterval(refresh, 1500);
