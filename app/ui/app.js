// The window: who's here, the open chat, and staying up to date. Everything else has its own file.
import { Chat, fileName } from "./chat.js";
import { icon } from "./icons.js";
import { button, face, iconButton, invoke, make } from "./parts.js";
import { loadWords, say } from "./say.js";
import { openSettings } from "./settings.js";
import { clearSide, closeSetting, drawSide } from "./side.js";
import { loadTheme } from "./theme.js";
import { openWizard } from "./wizard.js";

const $ = (id) => document.getElementById(id);

/** Everyone, from the last overview. */
let agents = [];
let running = false;
/** The ID of whoever is on screen. */
let current;
/** By ID. Chats are kept while the window is open. */
const chats = new Map();
const pictures = new Map();

const chat = () => chats.get(current);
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
  return [state ?? "off", STATES[state] ?? "Off"];
}

async function loadPicture(id) {
  if (pictures.has(id)) return;
  pictures.set(id, null);
  const picture = await invoke("picture", { agent: id }).catch(() => null);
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
    row("settings", "Settings", () => openSettings(wordsChanged)));
}

function wordsChanged() {
  drawNavEnd();
  draw();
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
  $("composer").hidden = $("header-buttons").hidden = !usable;
  $("header-face").replaceChildren(...(agent ? [face(agent.name, pictures.get(agent.id))] : []));
  $("name").textContent = agent?.name ?? "";
  $("doing").textContent = agent ? agent.broken ?? doing(agent)[1] : "";
  if (!usable) {
    clearSide();
    $("log").replaceChildren();
    return;
  }
  $("words").placeholder = `Message ${agent.name}`;
  chat().open(pictures.get(agent.id));
  drawSide(agent, chat().usage, async () => {
    await look();
    // Even if nothing changed, the setting they had open should close.
    draw();
  });
}

function draw() {
  drawAgents();
  drawChat();
  drawFiles();
  drawComposer();
}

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
  if (running && !agent.broken) await chat().connect();
  $("words").focus();
}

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
    first: !agents.length,
    user: agents.find((agent) => agent.user)?.user,
    async made(id) {
      $("home").hidden = false;
      drawNavEnd();
      await look();
      await choose(id);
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
  await look();
}

let seen;
async function look() {
  try {
    const overview = await invoke("overview");
    const was = running;
    ({ running, agents } = overview);
    if (running && !was) $("banner").hidden = true;
    if (!running && was) problem("Chameleon stopped, so nobody can answer.");
    if (current && !find(current)) current = undefined;
    // Only when something changed, so selecting text and screen readers aren't disturbed.
    const now = JSON.stringify(overview);
    if (now !== seen) draw();
    seen = now;
    if (running && current && !find(current).broken) await chat().connect();
  } catch (error) {
    problem(error);
  }
}

const wrongTheme = await loadTheme();
const wrongWords = await loadWords().then(() => undefined, String);
drawNavEnd();
await start();
if (agents.length) {
  $("home").hidden = false;
  await choose(agents[0].id);
} else newAgent();
if (wrongTheme ?? wrongWords) problem(wrongTheme ?? wrongWords);
setInterval(look, 1500);
