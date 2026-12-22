// Making someone new, one question at a time. To add a question, add it to QUESTIONS.
import { icon } from "./icons.js";
import { accessFields, box, button, choices, face, field, heartbeatFields, iconButton, invoke, make, mark, modelChoices, sayTime, toggle } from "./parts.js";
import { say } from "./say.js";
import { themeCards } from "./theme.js";

const place = document.getElementById("wizard");

const MEMORIES = [
  { id: "archive", icon: "archive", name: "Notes and an archive", about: "A short memory they always see, and a bigger one they search when they need it. Good for someone you'll know a long time." },
  { id: "file", icon: "file", name: "Just notes", about: "One short memory they always see. Simple, and cheap to run." },
  { id: "none", icon: "none", name: "No memory", about: "Every chat starts fresh." },
];
const ENGINES = [
  { id: "claude", icon: "spark", name: "Claude Code", about: "Your own copy, with your Claude plan or key" },
  { id: "codex", icon: "code", name: "Codex", about: "Your own copy, with your ChatGPT plan or key" },
  { id: "antigravity", icon: "look2", name: "Antigravity", about: "Your own copy, with your Google account" },
  { id: "provider", icon: "cloud", name: "An API key", about: "OpenRouter, Anthropic, OpenAI and many others" },
  { id: "endpoint", icon: "server", name: "Local or reseller", about: "Anything with an address, such as Ollama" },
];
// Names are pi's own. Any other name it knows can be typed.
const PROVIDERS = [
  ["openrouter", "OpenRouter"], ["anthropic", "Anthropic"], ["openai", "OpenAI"], ["google", "Google"],
  ["deepseek", "DeepSeek"], ["mistral", "Mistral"], ["groq", "Groq"], ["xai", "xAI"], ["moonshotai", "Moonshot"], ["zai", "Z.ai"],
].map(([id, name]) => ({ id, name }));
const SERVERS = [
  { id: "http://localhost:11434/v1", name: "Ollama", about: "On this computer" },
  { id: "http://localhost:1234/v1", name: "LM Studio", about: "On this computer" },
  { id: "http://localhost:8080/v1", name: "llama.cpp", about: "On this computer" },
];
const PICTURES = [{ name: "Pictures", extensions: ["png", "jpg", "jpeg", "webp", "gif"] }];

const named = (list, id) => list.find((item) => item.id === id)?.name ?? id;
const usesKey = ({ engine }) => engine === "provider" || engine === "endpoint";
const connection = (answers) => (answers.engine === "provider" ? answers.provider : answers.url).trim();
/** Set when they've been named, so questions can use it. */
const them = ({ name }) => name.trim() || "them";

/**
 * Each question has a `title`, and `draw(answers, wizard)` for its page. It can have:
 * `about`, `when` it's asked, whether it's `ready` to move on, and what the review says it is.
 */
const QUESTIONS = {
  welcome: {
    title: () => "Hi. Pick a look",
    about: () => say("Then you'll make your first agent. You can change everything later."),
    when: (answers) => answers.first,
    draw: (_, wizard) => [themeCards(wizard.problem)],
  },
  memory: {
    title: () => "How should they remember?",
    about: () => "This shapes them the most, so it comes first.",
    review: (answers) => ["Memory", named(MEMORIES, answers.memory), answers.transcripts ? "Keeps a full record" : "No full record"],
    draw: (answers, wizard) => [
      choices({ items: MEMORIES, chosen: answers.memory, label: "Memory", pick: (item) => wizard.set({ memory: item.id }) }),
      toggle("Keep a full record of every chat", "Plain files in their folder. Only you see them.", answers.transcripts, (on) => wizard.set({ transcripts: on })),
      toggle("Give them a keepsakes folder", "For pictures and moments they want to keep.", answers.keepsakes, (on) => wizard.set({ keepsakes: on })),
    ],
  },
  engine: {
    title: () => "What do they run on?",
    ready: (answers) => Boolean(answers.engine),
    review: (answers) => ["Runs on", named(ENGINES, answers.engine)],
    draw(answers, wizard) {
      const list = make("div", "", make("p", "quiet waiting", "Seeing what you have"));
      invoke("engines").then((installed) => {
        const items = ENGINES.map((engine) => ({
          ...engine,
          state: installed[engine.id] ? "" : engine.id === "provider" || engine.id === "endpoint" ? "Needs pi, which isn't installed yet" : "Not installed yet",
        }));
        if (!answers.engine) wizard.set({ engine: items.find((item) => !item.state)?.id });
        list.replaceChildren(choices({
          items, chosen: answers.engine, label: "What they run on", grid: true,
          pick: (item) => item.id !== answers.engine && wizard.set({ engine: item.id, model: undefined, modelName: undefined }),
        }));
      }, wizard.problem);
      return [list];
    },
  },
  connection: {
    title: (answers) => (answers.engine === "provider" ? "Whose API is it?" : "Where is it?"),
    when: usesKey,
    ready: (answers) => Boolean(connection(answers)),
    review: (answers) => answers.engine === "provider"
      ? ["Provider", named(PROVIDERS, answers.provider)] : ["Address", named(SERVERS, answers.url), answers.url],
    draw(answers, wizard) {
      const [part, items, other] = answers.engine === "provider"
        ? ["provider", PROVIDERS, "Another one, by the name pi uses"] : ["url", SERVERS, "Another address"];
      const key = box("input", { type: "password", autocomplete: "off", value: answers.key });
      key.addEventListener("input", () => wizard.set({ key: key.value }));
      const lookForKey = async () => {
        const name = connection(answers);
        key.placeholder = "";
        if (!name) return;
        // If the keyring doesn't work, saving a key says so. Most local models don't need one.
        const saved = await invoke("has_key", { name }).catch(() => false);
        if (saved && name === connection(answers)) key.placeholder = "Leave empty to use the one you saved";
      };
      const change = (value) => {
        // A key is only for the place it was typed for.
        key.value = "";
        wizard.set({ [part]: value, key: "", model: undefined, modelName: undefined });
      };
      const own = box("input", {
        value: items.some((item) => item.id === answers[part]) ? "" : answers[part],
        autocomplete: "off", spellcheck: false, placeholder: part === "url" ? "https://" : "",
      });
      const list = make("div");
      const drawList = () => list.replaceChildren(choices({
        items, chosen: answers[part], label: "Where", grid: true,
        pick(item) {
          own.value = "";
          change(item.id);
          lookForKey();
        },
      }));
      own.addEventListener("input", () => {
        change(part === "provider" ? own.value.trim().toLowerCase() : own.value.trim());
        drawList();
      });
      own.addEventListener("change", lookForKey);
      drawList();
      lookForKey();
      return [list, field(other, own),
        field(part === "url" ? "API key, if it needs one" : "API key", key, "Kept in your system's keyring, not in their folder.")];
    },
  },
  model: {
    title: () => "Which model?",
    when: (answers) => answers.engine !== "antigravity",
    ready: (answers) => !usesKey(answers) || Boolean(answers.model),
    review: (answers) => ["Model", answers.modelName ?? answers.model ?? "Its default"],
    draw: (answers, wizard) => [modelChoices({
      load: () => invoke("models", {
        engine: { ...engineOf(answers), ...(usesKey(answers) && { model: "" }) },
        key: usesKey(answers) ? answers.key.trim() : "",
      }),
      chosen: answers.model ?? null,
      pick: (model) => wizard.set({ model: model.id, modelName: model.name }),
    })],
  },
  access: {
    title: () => "What can they touch?",
    about: () => "They always have their own folder. Nothing else of yours, unless you add it here.",
    review({ access: { folders, shell, ask } }) {
      const count = folders.length === 1 ? "1 folder" : `${folders.length} folders`;
      const reach = [folders.length && count, shell && "commands"].filter(Boolean).join(" and ");
      return ["Can touch", reach || "Only their own things", reach && (ask ? "Asks you first" : "Doesn't ask first")];
    },
    draw: (answers, wizard) => [accessFields(answers.access, (access) => wizard.set({ access: { ...access, folders: [...access.folders] } }), wizard.problem)],
  },
  who: {
    title: () => "Who are they?",
    ready: (answers) => Boolean(answers.name.trim()),
    review: (answers) => ["Name", answers.name.trim(), answers.user.trim() && `Calls you ${answers.user.trim()}`],
    check: (answers) => invoke("check_name", { name: answers.name }),
    draw(answers, wizard) {
      const name = box("input", { value: answers.name, autocomplete: "off", maxLength: 60 });
      name.addEventListener("input", () => wizard.set({ name: name.value }));
      const user = box("input", { value: answers.user, autocomplete: "off", maxLength: 60 });
      user.addEventListener("input", () => wizard.set({ user: user.value }));
      const picture = make("div", "pictures");
      const drawPicture = () => picture.replaceChildren(
        button("quiet-button", async () => {
          try {
            const file = await window.__TAURI__.dialog.open({ filters: PICTURES });
            if (file) wizard.set({ preview: await invoke("chosen_picture", { file }), picture: file });
            drawPicture();
          } catch (error) {
            wizard.problem(error);
          }
        }, icon("image"), answers.picture ? "Choose another picture" : "Choose a picture"),
        ...(answers.picture ? [button("link", () => {
          wizard.set({ picture: null, preview: null });
          drawPicture();
        }, "Take it away")] : []));
      drawPicture();
      return [field("Their name", name), picture, field("What they call you", user, "You can leave this empty.")];
    },
  },
  soul: {
    title: (answers) => `What is ${them(answers)} like?`,
    about: () => "Write it the way you'd describe a person. Or leave it empty, and let them find out.",
    review: (answers) => ["Personality", answers.soul.trim() ? answers.soul.trim().split("\n")[0] : "Blank for now"],
    draw(answers, wizard) {
      const words = box("textarea", { rows: 11, value: answers.soul });
      words.setAttribute("aria-label", "Personality");
      words.addEventListener("input", () => wizard.set({ soul: words.value }));
      return [words];
    },
  },
  heartbeat: {
    title: () => "Should they wake up on their own?",
    about: () => "A heartbeat gives them time that isn't about you. It uses your plan or credit each time.",
    review: ({ heartbeat }) => ["Heartbeat", heartbeat ? `Every ${sayTime(heartbeat.every)}` : "Off"],
    draw: (answers, wizard) => [heartbeatFields(answers.heartbeat, (heartbeat) => wizard.set({ heartbeat }))],
  },
  review: {
    title: () => "Does this look right?",
    about: () => "Click anything to change it.",
    draw: (answers, wizard) => [make("div", "card rows", ...asked(answers).filter((id) => QUESTIONS[id].review).map((id) => {
      const [label, value, more] = QUESTIONS[id].review(answers);
      return button("row", () => wizard.go(id),
        icon(ICONS[id]), make("span", "", make("small", "", label), make("b", "", value), ...(more ? [make("small", "", more)] : [])), icon("next"));
    }))],
  },
};
const ICONS = { memory: "memory", engine: "spark", connection: "key", model: "model", access: "ask", who: "person", soul: "words", heartbeat: "heartbeat" };

const asked = (answers) => Object.keys(QUESTIONS).filter((id) => QUESTIONS[id].when?.(answers) ?? true);

/** `engine` as it goes in their profile. */
function engineOf({ engine, provider, url, model }) {
  if (engine === "provider") return { kind: engine, provider, model };
  if (engine === "endpoint") return { kind: engine, url, model };
  return model ? { kind: engine, model } : { kind: engine };
}

const makeThem = (answers) => invoke("create", {
  settings: {
    name: answers.name.trim(),
    user: answers.user.trim() || null,
    memory: answers.memory,
    transcripts: answers.transcripts,
    keepsakes: answers.keepsakes,
    engine: engineOf(answers),
    access: answers.access,
    heartbeat: answers.heartbeat,
  },
  soul: answers.soul,
  picture: answers.picture,
  key: usesKey(answers) ? answers.key.trim() : "",
});

/** Kept if they leave halfway, until someone's made. */
let answers;
let now;

/** `made` gets the new ID. Without anyone to go back to, `first`, it can't be closed. */
export function openWizard({ first, user, made, cancel }) {
  answers ??= {
    memory: "archive", transcripts: true, keepsakes: true, engine: undefined, provider: "openrouter", url: SERVERS[0].id, key: "",
    model: undefined, modelName: undefined, access: { folders: [], shell: false, ask: true },
    name: "", picture: null, preview: null, user: user ?? "", soul: "", heartbeat: null,
  };
  answers.first = first;
  if (!asked(answers).includes(now)) now = asked(answers)[0];
  /** How far they've got, so a change from the review can go straight back to it. */
  let reviewed = now === "review";

  const portrait = make("div", "portrait");
  const progress = make("div", "progress");
  const page = make("div", "question");
  const wrong = make("p", "wrong");
  wrong.setAttribute("role", "alert");
  const back = button("quiet-button", () => step(-1), icon("back"), "Back");
  const next = button("main", () => forward());

  const wizard = {
    set(more) {
      Object.assign(answers, more);
      drawAround();
    },
    problem(error) {
      wrong.textContent = String(error);
      wrong.hidden = false;
      wrong.scrollIntoView({ block: "nearest" });
    },
    go(id) {
      now = id;
      draw();
    },
  };

  function step(by) {
    const steps = asked(answers);
    const to = steps[steps.indexOf(now) + by];
    if (to) wizard.go(to);
  }

  async function forward() {
    if (next.disabled) return;
    const question = QUESTIONS[now];
    wrong.hidden = true;
    next.disabled = true;
    try {
      if (now === "review") {
        const id = await makeThem(answers);
        answers = now = undefined;
        close();
        return await made(id);
      }
      await question.check?.(answers);
    } catch (error) {
      wizard.problem(error);
      return drawAround();
    }
    // After the first time through, one change shouldn't mean every question again.
    const unanswered = asked(answers).find((id) => !(QUESTIONS[id].ready?.(answers) ?? true));
    if (reviewed) wizard.go(unanswered ?? "review");
    else step(1);
  }

  function close() {
    place.hidden = true;
    place.replaceChildren();
    removeEventListener("keydown", escape);
  }

  /** Everything but the question itself, so typing isn't interrupted. */
  function drawAround() {
    const steps = asked(answers);
    const at = steps.indexOf(now);
    progress.replaceChildren(...steps.map((_, step) => make("i", step <= at ? "done" : "")));
    progress.setAttribute("aria-label", `Step ${at + 1} of ${steps.length}`);
    back.hidden = at === 0;
    next.disabled = !(QUESTIONS[now].ready?.(answers) ?? true);
    next.replaceChildren(...(now === "review" ? [icon("check"), `Make ${them(answers)}`]
      : reviewed ? ["Done"] : [now === "welcome" ? "Start" : "Next", icon("next")]));

    const known = answers.name.trim() || answers.preview;
    const facts = steps.slice(0, now === "review" ? steps.length : at + 1)
      .filter((id) => QUESTIONS[id].review && id !== "who" && id !== "soul" && (QUESTIONS[id].ready?.(answers) ?? true))
      .map((id) => make("li", "", icon(ICONS[id]), make("span", "", QUESTIONS[id].review(answers)[1])));
    portrait.replaceChildren(
      known ? face(answers.name, answers.preview) : mark(),
      make("h2", "", answers.name.trim() || (now === "welcome" ? "Chameleon" : say("New agent"))),
      make("ul", "", ...facts));
  }

  function draw() {
    if (now === "review") reviewed = true;
    const question = QUESTIONS[now];
    wrong.hidden = true;
    const title = make("h1", "", question.title(answers));
    title.tabIndex = -1;
    const about = question.about?.(answers);
    page.replaceChildren(title, ...(about ? [make("p", "quiet", about)] : []), ...question.draw(answers, wizard), wrong);
    drawAround();
    page.scrollTop = 0;
    (page.querySelector("input:not([type=checkbox], [type=search], [type=number], [type=password]), .question > textarea") ?? title).focus();
  }

  const escape = (event) => {
    if (event.key === "Escape" && !first) {
      close();
      cancel();
    }
  };
  addEventListener("keydown", escape);
  page.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && event.target.tagName === "INPUT" && !event.isComposing) forward();
  });

  const right = make("div", "wizard-page", progress, page, make("div", "steps", back, next));
  if (!first) {
    const leave = iconButton("close", "Close", () => {
      close();
      cancel();
    });
    leave.classList.add("leave");
    right.append(leave);
  }
  place.replaceChildren(portrait, right);
  place.hidden = false;
  draw();
}
