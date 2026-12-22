// One conversation: what's been said, and the connection it comes through.
import { icon } from "./icons.js";
import { button, face, invoke, make } from "./parts.js";
import { markdown } from "./markdown.js";
import { refer } from "./say.js";

const { Channel } = window.__TAURI__.core;
const log = document.getElementById("log");
const window_id = crypto.randomUUID().slice(0, 8);
let sent = 0;

const TOOLS = {
  remember: ["memory", "Remembering something"],
  revise_memory: ["memory", "Tidying their memory"],
  search_archive: ["archive", "Searching their archive"],
  read_archive: ["archive", "Reading their archive"],
  search_records: ["search", "Looking back through past chats"],
  read_record: ["search", "Reading a past chat"],
  keep: ["keepsake", "Keeping something"],
  list_keepsakes: ["keepsake", "Looking at their keepsakes"],
  open_keepsake: ["keepsake", "Looking at a keepsake"],
  list_folder: ["folder", "Looking in a folder"],
  read_file: ["file", "Reading a file"],
  write_file: ["file", "Writing a file"],
  edit_file: ["file", "Changing a file"],
  run_command: ["command", "Running a command"],
  read_skill: ["file", "Reading a skill"],
  try_addon: ["addon", "Trying the add-on"],
  turn_on_addon: ["addon", "Turning on the add-on"],
  set_next_heartbeat: ["heartbeat", "Choosing their next heartbeat"],
  edit_personality: ["words", "Changing their personality"],
  choose_name: ["person", "Choosing their name"],
  change_pronouns: ["person", "Changing their pronouns"],
  rewrite_heartbeat: ["heartbeat", "Rewriting their heartbeat"],
};
function tool(name) {
  const plain = name.replace(/^mcp__chameleon__/, "");
  const [addon, its] = plain.split("__");
  if (its) return ["addon", `Using ${its.replaceAll("_", " ")} from ${addon.replaceAll("-", " ")}`];
  return TOOLS[plain] ?? ["tool", `Using ${plain.replaceAll("_", " ")}`];
}

export const fileName = (path) => path.split(/[\\/]/).at(-1);

export class Chat {
  /** `changed` is called when the window should be drawn again, `problem` with what went wrong. */
  constructor(agent, { changed, problem }) {
    this.agent = agent.id;
    this.name = agent.name;
    this.pronouns = agent.pronouns;
    this.transcripts = agent.transcripts;
    this.changed = changed;
    this.problem = problem;
    this.log = make("div", "said");
    this.hello = make("div", "hello");
    this.typing = make("div", "typing", make("i"), make("i"), make("i"));
    this.typing.setAttribute("aria-label", `${this.name} is replying`);
    this.typing.hidden = true;
    this.draft = "";
    this.files = [];
    this.asks = new Map();
    /** Messages sent from this window, which it has already shown. */
    this.mine = new Set();
    this.usage = null;
    this.replying = false;
    this.connected = false;
  }

  /** Puts this chat on screen. */
  open(picture) {
    this.hello.replaceChildren(face(this.name, picture), make("p", "", `Say hi to ${this.name}`));
    if (!log.contains(this.log)) {
      log.replaceChildren(this.hello, this.log, this.typing);
      this.toEnd();
    }
  }

  async connect() {
    if (this.connected) return;
    this.connected = true;
    const updates = new Channel();
    updates.onmessage = (update) => {
      const pinned = this.isAtEnd();
      this.show(update);
      this.typing.hidden = !this.replying || Boolean(this.reply) || this.asks.size > 0;
      if (pinned) this.toEnd();
      // These only change the chat, and arrive many times a second. Drawing everything again
      // each time would take buttons away in the middle of a click.
      if (!["text", "tool", "note"].includes(update.is)) this.changed();
    };
    try {
      await invoke("open_chat", { agent: this.agent, updates });
    } catch (error) {
      this.connected = false;
      this.problem(error);
    }
  }

  isAtEnd() {
    return log.contains(this.log) && log.scrollHeight - log.scrollTop - log.clientHeight < 60;
  }

  toEnd() {
    log.scrollTop = log.scrollHeight;
  }

  add(element) {
    this.log.append(element);
    this.reply = this.activity = null;
    return element;
  }

  note(text, name) {
    this.add(make("div", "note", ...(name ? [icon(name)] : []), make("span", "", text)));
  }

  wrong(text) {
    this.add(make("div", "note wrong", icon("problem"), make("span", "", text)));
  }

  /** Why a reply ended early. */
  ended(problem) {
    if (problem === "stopped") this.note("Stopped", "stop");
    else this.wrong(`That didn't work: ${problem}`);
  }

  /** Something the user said. */
  said(text, files = []) {
    const given = files.map((file) => make("span", "given", icon("file"), fileName(file)));
    this.add(make("div", "message mine", ...(given.length ? [make("div", "", ...given)] : []), ...(text ? markdown(text) : [])));
  }

  /** More of what they're saying. */
  text(more) {
    if (!this.reply) {
      // A line break between tools isn't a message.
      if (!more.trim()) return;
      this.add(make("div", "message"));
      this.reply = { element: this.log.lastElementChild, text: "" };
    }
    const reply = this.reply;
    reply.text += more;
    if (reply.drawing) return;
    reply.drawing = true;
    requestAnimationFrame(() => {
      const pinned = this.isAtEnd();
      reply.drawing = false;
      reply.element.replaceChildren(...markdown(reply.text));
      if (pinned) this.toEnd();
    });
  }

  /** Tools used one after another share a line. */
  tool(name) {
    const [picture, words] = tool(name);
    const label = refer(words, this.pronouns);
    if (!this.activity) {
      this.add(make("div", "note activity"));
      this.activity = { element: this.log.lastElementChild, used: new Map() };
      this.reply = null;
    }
    const { element, used } = this.activity;
    used.set(label, { picture, times: (used.get(label)?.times ?? 0) + 1 });
    element.replaceChildren(...[...used].map(([label, { picture, times }]) =>
      make("span", "", icon(picture), times > 1 ? `${label} ×${times}` : label)));
  }

  show(update) {
    switch (update.is) {
      case "hello":
        this.replying = update.replying;
        if (update.chatting && !this.log.childElementCount) this.remember();
        break;
      case "started":
        this.replying = true;
        this.reply = this.activity = null;
        if (update.id && this.mine.delete(update.id)) break;
        if (update.from === "heartbeat") this.note(update.text, "heartbeat");
        else if (update.from !== "you") this.note(update.text, "bell");
        else this.said(update.text);
        break;
      case "text":
        this.text(update.text);
        break;
      case "tool":
        this.tool(update.name);
        break;
      case "note":
        this.note(update.text);
        break;
      case "usage":
        this.usage = update;
        break;
      case "ask":
        this.ask(update);
        break;
      case "answered":
        this.answered(update);
        break;
      case "finished":
        this.replying = false;
        this.reply = this.activity = null;
        if (update.problem) this.ended(update.problem);
        break;
      case "ended":
        this.connected = this.replying = false;
        this.reply = this.activity = null;
        this.note("This chat has ended", "sleep");
        break;
      case "error":
        this.connected = this.replying = false;
        // Nobody can answer these any more, and their numbers get used again.
        for (const ask of [...this.asks.keys()]) this.answered({ ask, allowed: null });
        this.wrong(update.text);
        break;
    }
  }

  /** Shows a chat that was already going when this window opened. */
  async remember() {
    if (!this.transcripts) {
      this.note(refer("You're back in the same chat. They don't keep a record, so what was said isn't shown.", this.pronouns));
      return;
    }
    const lines = await invoke("history", { agent: this.agent }).catch(this.problem);
    // What's said while that loads belongs after it.
    const now = this.log;
    const { reply, activity } = this;
    this.log = make("div");
    for (const { from, text, files } of lines ?? []) {
      if (from === this.name) this.add(make("div", "message", ...markdown(text)));
      else if (from === "heartbeat") this.note(text, "heartbeat");
      else if (from === "event") this.note(text, "bell");
      else if (from === "tool") this.note(text, "tool");
      else if (from === "problem") this.ended(text);
      else this.said(text, files);
    }
    now.prepend(...this.log.childNodes);
    Object.assign(this, { log: now, reply, activity });
    if (log.contains(now)) this.toEnd();
  }

  ask({ ask, what, why }) {
    if (this.asks.has(ask)) return;
    const answer = (allow) => async () => {
      for (const each of buttons) each.disabled = true;
      if (!(await this.do({ do: "answer", ask, allow }))) for (const each of buttons) each.disabled = false;
    };
    const buttons = [button("main yes", answer(true), icon("check"), "Yes"), button("no", answer(false), icon("close"), "No")];
    const [first, ...rest] = what.trimEnd().split("\n");
    const more = rest.join("\n").trim();
    const card = make("div", "ask", make("p", "", `${this.name} wants to ${first}`));
    if (more) card.append(make("pre", "", more));
    if (why) card.append(make("p", "risk", icon("problem"), why));
    card.append(make("div", "answers", ...buttons));
    this.asks.set(ask, this.add(card));
  }

  answered({ ask, allowed }) {
    const card = this.asks.get(ask);
    this.asks.delete(ask);
    if (!card) return;
    const answer = allowed === null ? "Nobody answered, so no" : allowed ? "You said yes" : "You said no";
    card.classList.add("over");
    card.lastElementChild.replaceWith(make("p", "answer", icon(allowed ? "check" : "close"), answer));
  }

  async send(text, files) {
    await this.connect();
    const id = `${window_id}-${++sent}`;
    this.mine.add(id);
    if (!(await this.do({ do: "say", id, text, files }))) return false;
    this.said(text, files);
    this.toEnd();
    return true;
  }

  async startAgain() {
    if (!(await this.do({ do: "fresh" }))) return;
    this.log.replaceChildren();
    this.reply = this.activity = this.usage = null;
  }

  async do(request) {
    try {
      await invoke("send", { agent: this.agent, request });
      return true;
    } catch (error) {
      this.problem(error);
      return false;
    }
  }
}
