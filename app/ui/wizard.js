// Making someone new, one question at a time. To add a question, add it to QUESTIONS, its first
// answer to `answers` in openWizard, and what gets saved to makeThem.
import { icon } from "./icons.js";
import { accessFields, box, button, choices, face, field, heartbeatFields, iconButton, invoke, make, mark, modelChoices, pickOrType, pronounFields, sayAccess, sayTime, toggle } from "./parts.js";
import { refer, referAll, say, speakOf } from "./say.js";
import { extraFields } from "./addons.js";
import { BRING, bringFields, fileName, wakeFields, WISH } from "./extras.js";
import { projectsToggle, youFields } from "./settings.js";
import { setUp, updateOffer } from "./setup.js";
import { cornerCards, fontFields, themeCards } from "./theme.js";
import { isReviewed, reviewToggle, sayPrivate, toldFields } from "./told.js";

const place = document.getElementById("wizard");

const MEMORIES = [
  { id: "archive", icon: "archive", name: "Notes and an archive", about: "A short memory they always see, and a bigger one they search." },
  { id: "file", icon: "file", name: "Just notes", about: "One short memory they always see." },
  { id: "none", icon: "none", name: "No memory", about: "Every chat starts fresh." },
  { id: "custom", icon: "helper", name: "Custom", about: "Describe it, and a helper builds it with you." },
];
const ENGINES = [
  { id: "claude", icon: "spark", name: "Claude Code", about: "Your Claude plan or key" },
  { id: "codex", icon: "code", name: "Codex", about: "Your ChatGPT plan or key" },
  { id: "antigravity", icon: "look2", name: "Antigravity", about: "Your Google account" },
  { id: "provider", icon: "cloud", name: "An API key", about: "OpenRouter, Anthropic, OpenAI and others" },
  { id: "endpoint", icon: "server", name: "Local or reseller", about: "Anything with an address, such as Ollama" },
];
// Names are pi's own. Any other name it knows can be typed.
const PROVIDERS = [
  ["openrouter", "OpenRouter"], ["anthropic", "Anthropic"], ["openai", "OpenAI"], ["google", "Google"],
  ["deepseek", "DeepSeek"], ["mistral", "Mistral"], ["groq", "Groq"], ["xai", "xAI"], ["moonshotai", "Moonshot"], ["zai", "Z.ai"],
].map(([id, name]) => ({ id, name }));
const SERVERS = [
  { id: "http://localhost:11434/v1", name: "Ollama", about: "localhost:11434" },
  { id: "http://localhost:1234/v1", name: "LM Studio", about: "localhost:1234" },
  { id: "http://localhost:8080/v1", name: "llama.cpp", about: "localhost:8080" },
];
const PICTURES = [{ name: "Pictures", extensions: ["png", "jpg", "jpeg", "webp", "gif"] }];

const named = (list, id) => list.find((item) => item.id === id)?.name ?? id;
const usesPi = (part) => part === "provider" || part === "endpoint";
const usesKey = ({ engine }) => usesPi(engine);
const connection = (answers) => (answers.engine === "provider" ? answers.provider : answers.url).trim();

const partName = (part) => (usesPi(part) ? "pi" : part === "container" ? "their container" : named(ENGINES, part));
const sayNeed = (part, need) =>
  !need ? "" : need.do === "sign_in" ? "Not signed in" : usesPi(part) ? "Needs pi" : "Not installed";

/** Its page stays in the wizard after it's done, so going back works. */
function noteNeed(answers, part) {
  if (answers.needs[part] && !answers.settingUp.includes(part)) answers.settingUp.push(part);
}

const setUpPage = (part, answers, wizard) => setUp({
  part, name: partName(part), need: answers.needs[part],
  changed: (need) => wizard.set({ needs: { ...answers.needs, [part]: need } }),
});

/** What the review says for things that aren't set up. The summary on the left leaves them out. */
const NOTHING = { extras: "None", heartbeat: "Off", wake: "Nothing else" };

/**
 * Each question has a `title`, and `draw(answers, wizard)` for its page. It can have:
 * `about`, `when` it's asked, whether it's `ready` to move on, a `check` before that, and an
 * `icon` and `review` (its label, answer and a detail) if it belongs on the last page.
 */
const QUESTIONS = {
  welcome: {
    title: () => "Pick a look",
    when: (answers) => answers.first,
    draw: (_, wizard) => [themeCards(wizard.problem), cornerCards(wizard.problem), fontFields(wizard.problem)],
  },
  terms: {
    title: () => "Before you start",
    when: (answers) => answers.first,
    draw(_, wizard) {
      const list = make("ul", "terms");
      invoke("terms").then((terms) => list.replaceChildren(...terms.map((term) => make("li", "", say(term)))), wizard.problem);
      return [list];
    },
  },
  you: {
    title: () => "Who are you?",
    when: (answers) => answers.first,
    async check(answers) {
      await invoke("save_you", { you: answers.you });
      await invoke("use_projects", { on: answers.projects });
    },
    draw(answers, wizard) {
      return [...youFields(answers.you, (you) => wizard.set({ you })), projectsToggle(answers.projects, (projects) => wizard.set({ projects }))];
    },
  },
  memory: {
    icon: "memory",
    title: () => "How should they remember?",
    ready: (answers) => answers.memory !== "custom" || Boolean(answers.memoryWish.trim()),
    review: (answers) => ["Memory", named(MEMORIES, answers.memory), [
      answers.transcripts ? `Full record${answers.private_transcripts ? ", only for you" : ""}` : "No full record",
      isReviewed(answers) && "background review",
    ].filter(Boolean).join(", ")],
    draw(answers, wizard) {
      const record = make("div", "stack");
      const change = (more) => {
        wizard.set(more);
        drawRecord();
      };
      const drawRecord = () => {
        const { transcripts, private_transcripts, memory } = answers;
        const privately = toggle("Keep the record private", refer(sayPrivate(answers)), private_transcripts, (on) => change({ private_transcripts: on }));
        privately.classList.add("inside");
        const at = [...record.querySelectorAll("input")].indexOf(document.activeElement);
        record.replaceChildren(
          toggle("Keep a full record of every chat", transcripts && private_transcripts ? "" : refer("They can look back through it."), transcripts, (on) => change({ transcripts: on })),
          ...(transcripts ? [privately] : []),
          ...(["archive", "file"].includes(memory) ? [reviewToggle(answers, (on) => change({ background_review: on }))] : []));
        record.querySelectorAll("input")[at]?.focus();
      };
      drawRecord();
      const wish = box("textarea", { rows: 4, value: answers.memoryWish, placeholder: WISH });
      wish.setAttribute("aria-label", "What do you want?");
      wish.addEventListener("input", () => wizard.set({ memoryWish: wish.value }));
      wish.hidden = answers.memory !== "custom";
      return [
        choices({
          items: referAll(MEMORIES), chosen: answers.memory, label: "Memory",
          pick(item) {
            change({ memory: item.id });
            wish.hidden = item.id !== "custom";
            if (!wish.hidden) wish.focus();
          },
        }),
        wish,
        record,
        toggle(refer("Give them a keepsakes folder"), refer("Pictures and moments they want to keep."), answers.keepsakes, (on) => wizard.set({ keepsakes: on })),
      ];
    },
  },
  engine: {
    icon: "spark",
    title: () => "What do they run on?",
    ready: (answers) => Boolean(answers.engine),
    review: (answers) => ["Runs on", named(ENGINES, answers.engine)],
    check: (answers) => noteNeed(answers, answers.engine),
    draw(answers, wizard) {
      const list = make("div", "", make("p", "quiet waiting", "Seeing what you have"));
      Promise.all(ENGINES.map(({ id }) => invoke("need", { part: id }))).then((needs) => {
        const items = ENGINES.map((engine, at) => ({ ...engine, state: sayNeed(engine.id, needs[at]) }));
        answers.needs = Object.fromEntries(ENGINES.map(({ id }, at) => [id, needs[at]]));
        if (!answers.engine) wizard.set({ engine: items.find((item) => !item.state)?.id });
        list.replaceChildren(choices({
          items, chosen: answers.engine, label: refer("What they run on"), grid: true,
          pick: (item) => item.id !== answers.engine && wizard.set({ engine: item.id, model: undefined, modelName: undefined }),
        }));
      }, wizard.problem);
      return [list];
    },
  },
  engineSetUp: {
    title: (answers) => `Set up ${partName(answers.engine)}`,
    when: (answers) => answers.settingUp.includes(answers.engine),
    ready: (answers) => !answers.needs[answers.engine],
    draw: (answers, wizard) => [setUpPage(answers.engine, answers, wizard)],
  },
  connection: {
    icon: "key",
    title: (answers) => (answers.engine === "provider" ? "Whose API is it?" : "Where is it?"),
    when: usesKey,
    // It starts filled in, so it only counts once they've seen it.
    ready: (answers) => answers.connected === answers.engine && Boolean(connection(answers)),
    review: (answers) => answers.engine === "provider"
      ? ["Provider", named(PROVIDERS, answers.provider)] : ["Address", named(SERVERS, answers.url), answers.url],
    draw(answers, wizard) {
      answers.connected = answers.engine;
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
        field(part === "url" ? "API key, if it needs one" : "API key", key, "Goes in your system's keyring.")];
    },
  },
  model: {
    icon: "model",
    title: () => "Which model?",
    when: (answers) => answers.engine !== "antigravity",
    ready: (answers) => !usesKey(answers) || Boolean(answers.model),
    review: (answers) => ["Model", answers.modelName ?? answers.model ?? `${partName(answers.engine)}'s default`],
    draw(answers, wizard) {
      const list = make("div");
      const drawList = () => list.replaceChildren(modelChoices({
        load: () => invoke("models", {
          engine: { ...engineOf(answers), ...(usesKey(answers) && { model: "" }) },
          key: usesKey(answers) ? answers.key.trim() : "",
        }),
        chosen: answers.model ?? null,
        pick: (model) => wizard.set({ model: model.id, modelName: model.name }),
      }));
      drawList();
      return [...(usesKey(answers) ? [] : [updateOffer(answers.engine, partName(answers.engine), drawList)]), list];
    },
  },
  access: {
    icon: "ask",
    title: () => "What can they touch?",
    review: (answers) => ["Can touch", ...sayAccess({ ...answers.access, shell: answers.access.shell && !answers.tools_off.includes("run_command") })],
    async check(answers) {
      const { reach, shell } = answers.access;
      answers.contained = reach === "container" && shell;
      if (!answers.contained) return;
      answers.needs.container = await invoke("need", { part: "container" });
      noteNeed(answers, "container");
    },
    draw: (answers, wizard) => settle(answers) && [accessFields(answers.access, (access) => wizard.set({ access: { ...access } }), wizard.problem,
      { kind: answers.engine, privateRecord: answers.transcripts && answers.private_transcripts })],
  },
  containerSetUp: {
    title: () => "Set up their container",
    when: (answers) => answers.contained && answers.settingUp.includes("container"),
    ready: (answers) => !answers.needs.container,
    draw: (answers, wizard) => [setUpPage("container", answers, wizard)],
  },
  who: {
    icon: "person",
    title: () => "Who are they?",
    ready: (answers) => answers.name_later || Boolean(answers.name.trim()),
    review: (answers) => ["Name", answers.name_later ? refer("Up to them") : answers.name.trim(), [
      answers.pronouns_later ? refer("Pronouns up to them") : answers.pronouns,
      answers.soul.trim().split("\n")[0] || "No personality yet",
      answers.source && `${refer("A helper imports them from")} ${fileName(answers.source)}`,
    ].filter(Boolean).join(" · ")],
    check: (answers) => answers.name_later || invoke("check_name", { name: answers.name }),
    draw(answers, wizard) {
      settle(answers);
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
      const words = box("textarea", { rows: 6, value: answers.soul });
      words.addEventListener("input", () => wizard.set({ soul: words.value }));
      const load = button("quiet-button", async () => {
        try {
          const file = await window.__TAURI__.dialog.open({});
          if (!file) return;
          words.value = (await invoke("read_persona", { file })).trim();
          wizard.set({ soul: words.value });
        } catch (error) {
          wizard.problem(error);
        }
      }, icon("file"), "Choose a file");
      const about = make("div", "stack");
      const drawAbout = () => about.replaceChildren(
        field(refer("What are they like?"), words),
        make("div", "pictures", load, make("small", "", "Such as a SOUL.md or persona file")),
        toggle(refer("Let them edit this"), "", answers.can_edit_self, (on) => wizard.set({ can_edit_self: on })),
        bringFields(say("Import an existing agent"), answers.source, (source) => wizard.set({ source }), wizard.problem));
      drawAbout();
      return [
        ...pickOrType({
          label: refer("Their name"), value: answers.name, picks: [], later: answers.name_later,
          changed: (name, name_later) => wizard.set({ name: name ?? "", name_later }),
        }),
        ...pronounFields(answers.pronouns, (pronouns, pronouns_later) => {
          speakOf(pronouns);
          wizard.set({ pronouns, pronouns_later });
          drawAbout();
        }, answers.pronouns_later),
        picture, about];
    },
  },
  extras: {
    icon: "addon",
    title: () => "Add-ons and skills?",
    review({ addons, addonNames, skills, addonWish }) {
      const on = [...addons.map((id) => addonNames[id] ?? id), ...skills].join(", ");
      const helper = addonWish.trim() && "A helper will make one";
      return ["Add-ons and skills", on || helper || NOTHING.extras, on && helper];
    },
    draw(answers, wizard) {
      const wish = box("textarea", { rows: 4, value: answers.addonWish, placeholder: WISH });
      wish.setAttribute("aria-label", "What do you want?");
      wish.addEventListener("input", () => wizard.set({ addonWish: wish.value }));
      wish.hidden = !answers.addonWish;
      const make_one = toggle("Make one with a helper", "Say what you want. A helper builds it, tests it with you, and asks before each change.", !wish.hidden, (on) => {
        wish.hidden = !on;
        if (on) wish.focus();
        else wizard.set({ addonWish: (wish.value = "") });
      });
      return [extraFields(answers, ({ names, ...now }) => wizard.set({ ...now, addonNames: names }), wizard.problem, make_one, wish)];
    },
  },
  heartbeat: {
    icon: "heartbeat",
    title: () => "Set up heartbeats?",
    about: () => "Wakes them on a timer, for time of their own.",
    review: ({ heartbeat }) => ["Heartbeat", heartbeat ? `Every ${sayTime(heartbeat.every)}` : NOTHING.heartbeat],
    draw: (answers, wizard) => settle(answers) && [heartbeatFields(answers.heartbeat, (heartbeat) => wizard.set({ heartbeat }))],
  },
  wake: {
    icon: "bell",
    title: () => "What else can wake them?",
    about: () => "Add-ons can, and so can any script.",
    review: ({ wake }) => ["Wakes for", wake.map((rule) => rule.on).join(", ") || NOTHING.wake],
    draw: (answers, wizard) => [wakeFields(answers, answers.addons, slug(answers.name || say("New agent")), (now) => wizard.set(now), wizard.problem)],
  },
  told: {
    icon: "look2",
    title: () => "What they're told",
    about: () => "At the start of every chat, in this order.",
    review: ({ prompt, tools_off }) => ["What they're told", Object.keys(prompt).length ? "With your changes" : "The usual", tools_off.length ? `${tools_off.length} ${tools_off.length === 1 ? "tool" : "tools"} off` : ""],
    draw: (answers, wizard) => [toldFields({
      load: () => invoke("would_be_told", { settings: settingsOf(answers), soul: answers.soul, prompt: answers.prompt }),
      change(id, text) {
        const { [id]: _, ...prompt } = answers.prompt;
        wizard.set({ prompt: text === null ? prompt : { ...prompt, [id]: text } });
        return true;
      },
      pages: Object.fromEntries([["name", "who"], ["soul", "who"], ...(answers.first ? [["you", "you"]] : [])].map(([part, page]) => [part, () => wizard.go(page, "told")])),
      problem: wizard.problem,
      live: true,
      time: { on: answers.tell_time, changed: (tell_time) => wizard.set({ tell_time }) },
      tools: {
        off: answers.tools_off, kind: answers.engine,
        changed(tools_off) {
          wizard.set({ tools_off });
          return true;
        },
      },
    })],
  },
  review: {
    title: () => "Does this look right?",
    draw: (answers, wizard) => [make("div", "card rows", ...asked(answers).filter((id) => QUESTIONS[id].review).map((id) => {
      const [label, value, more] = QUESTIONS[id].review(answers);
      return button("row", () => wizard.go(id),
        icon(QUESTIONS[id].icon), make("span", "", make("small", "", refer(label)), make("b", "", value), ...(more ? [make("small", "", more)] : [])), icon("next"));
    }))],
  },
};

const asked = (answers) => Object.keys(QUESTIONS).filter((id) => QUESTIONS[id].when?.(answers) ?? true);

/** `engine` as it goes in their profile. */
function engineOf({ engine, provider, url, model }) {
  if (engine === "provider") return { kind: engine, provider, model };
  if (engine === "endpoint") return { kind: engine, url, model };
  return model ? { kind: engine, model } : { kind: engine };
}

/** Close enough to their folder's name for showing a command. */
const slug = (name) => name.trim().toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "-");

/** Makes them, then any helpers. Returns their ID, and the helpers with what to say to each. */
async function makeAll(answers) {
  const agent = await makeThem(answers);
  const helpers = [];
  const help = async (job, say, source = null) => helpers.push({ id: await invoke("make_helper", { job, agent, source }), say });
  if (answers.memory === "custom") await help("memory", answers.memoryWish.trim());
  if (answers.source) await help("import", BRING, answers.source);
  if (answers.addonWish.trim()) await help("addon", answers.addonWish.trim());
  return { agent, helpers };
}

/** Tools turned off on a later page that have a switch of their own on an earlier one: turns off that instead. */
function settle(answers) {
  const { access, heartbeat, tools_off } = answers;
  const off = (tool) => tools_off.includes(tool);
  if (off("run_command")) answers.access = { ...access, shell: false };
  if (off("edit_personality")) answers.can_edit_self = false;
  if (heartbeat) {
    answers.heartbeat = { ...heartbeat, can_choose_next: heartbeat.can_choose_next && !off("set_next_heartbeat"), can_rewrite: heartbeat.can_rewrite && !off("rewrite_heartbeat") };
  }
  const switches = ["run_command", "edit_personality", "set_next_heartbeat", "rewrite_heartbeat"];
  answers.tools_off = tools_off.filter((tool) => !switches.includes(tool));
  return true;
}

/** As they go in their profile. */
const settingsOf = (answers) => ({
  name: answers.name.trim(),
  pronouns: answers.pronouns,
  up_to_them: [...(answers.name_later ? ["name"] : []), ...(answers.pronouns_later ? ["pronouns"] : [])],
  tell_time: answers.tell_time,
  // Until the helper has made something better.
  memory: answers.memory === "custom" ? "archive" : answers.memory,
  transcripts: answers.transcripts,
  private_transcripts: answers.transcripts && answers.private_transcripts,
  background_review: isReviewed(answers),
  can_edit_self: answers.can_edit_self,
  keepsakes: answers.keepsakes,
  engine: engineOf(answers),
  access: answers.access,
  heartbeat: answers.heartbeat,
  addons: answers.addons,
  skills: answers.skills,
  tools_off: answers.tools_off,
  wake: answers.wake,
  missed: answers.missed,
});

const makeThem = (answers) => invoke("create", { asked: {
  settings: settingsOf(answers),
  soul: answers.soul,
  prompt: answers.prompt,
  picture: answers.picture,
  key: usesKey(answers) ? answers.key.trim() : "",
  form: answers.form,
  answers: answers.addon_settings,
} });

/** Kept if they leave halfway, until someone's made. */
let answers;
let now;

/** `made` gets the new ID and any helpers, from makeAll. Without anyone to go back to, `first`, it can't be closed. */
export function openWizard({ first, made, cancel }) {
  answers ??= {
    memory: "archive", transcripts: true, private_transcripts: false, background_review: false, can_edit_self: true, keepsakes: true, engine: undefined, provider: "openrouter", url: SERVERS[0].id, key: "",
    model: undefined, modelName: undefined, needs: {}, settingUp: [], contained: false, access: { reach: "container", folders: [], shell: true, ask: "never" },
    you: { name: null, pronouns: null }, projects: false, name: "", name_later: false, pronouns: null, pronouns_later: false, tell_time: false, picture: null, preview: null, soul: "", heartbeat: null,
    memoryWish: "", addonWish: "", source: null, addons: [], addonNames: {}, addon_settings: {}, form: crypto.randomUUID(), skills: [], tools_off: [], wake: [], missed: "keep", prompt: {},
  };
  answers.first = first;
  if (!asked(answers).includes(now)) now = asked(answers)[0];
  /** Where a change goes straight back to, instead of asking every question again. */
  let returnTo = null;
  speakOf(answers.pronouns);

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
      wrong.hidden = !error;
      if (error) wrong.scrollIntoView({ block: "nearest" });
    },
    /** `from` is where to come back to. */
    go(id, from) {
      if (from) returnTo = from;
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
        const all = await makeAll(answers);
        answers = now = undefined;
        close();
        return await made(all);
      }
      await question.check?.(answers);
    } catch (error) {
      wizard.problem(error);
      return drawAround();
    }
    const unanswered = asked(answers).find((id) => !(QUESTIONS[id].ready?.(answers) ?? true));
    if (returnTo) wizard.go(unanswered ?? returnTo);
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
    next.replaceChildren(...(now === "review" ? [icon("check"), `Make ${answers.name.trim() || refer("them")}`]
      : returnTo ? ["Done"] : [{ welcome: "Start", terms: "I agree" }[now] ?? "Next", icon("next")]));

    const known = answers.name.trim() || answers.preview;
    const facts = steps.slice(0, now === "review" ? steps.length : at + 1)
      .filter((id) => QUESTIONS[id].review && !["who", "told"].includes(id) && (QUESTIONS[id].ready?.(answers) ?? true))
      .map((id) => [id, QUESTIONS[id].review(answers)[1]])
      .filter(([id, value]) => value !== NOTHING[id])
      .map(([id, value]) => make("li", "", icon(QUESTIONS[id].icon), make("span", "", value)));
    portrait.replaceChildren(
      known ? face(answers.name, answers.preview) : mark(),
      make("h2", "", answers.name.trim() || (now === "welcome" ? "Chameleon" : say("New agent"))),
      make("ul", "", ...facts));
  }

  function draw() {
    if (now === "review") returnTo = "review";
    else if (now === returnTo) returnTo = null;
    const question = QUESTIONS[now];
    wrong.hidden = true;
    const title = make("h1", "", refer(question.title(answers)));
    title.tabIndex = -1;
    const about = question.about?.(answers);
    page.replaceChildren(title, ...(about ? [make("p", "quiet", refer(about))] : []), ...question.draw(answers, wizard), wrong);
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
