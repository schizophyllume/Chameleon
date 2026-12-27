// Someone's settings, a section for each.
import { icon } from "./icons.js";
import { accessFields, box, button, choices, face, field, heartbeatFields, invoke, make, modelChoices, pickOrType, pictureFields, pronounFields, toggle } from "./parts.js";
import { extraFields } from "./addons.js";
import { askHelper, BRING, bringFields, getHelp, wakeFields } from "./extras.js";
import { keyFields } from "./keys.js";
import { refer, speakOf } from "./say.js";
import { openPane } from "./settings.js";
import { updateOffer } from "./setup.js";
import { askInBox, closeBox, PARTS, sayEffort, TITLES } from "./side.js";
import { reviewToggle, sayPrivate, toldFields } from "./told.js";

const CACHES = [
  { id: "1h", name: "1 hour", about: "Saves more when you take breaks" },
  { id: "5m", name: "5 minutes", about: "Best when you reply quickly" },
];

// To add a setting: its page here and when it starts below, and its title, icon and `row` in side.js.
// Then `Setting` in crates/core/src/profile.rs saves it, and `Card` in app/src/main.rs shows it.
const EDITORS = {
  model(agent, save) {
    const list = make("div");
    const draw = () => list.replaceChildren(modelChoices({
      load: () => invoke("models_for", { agent: agent.id }),
      chosen: agent.model,
      async pick(model) {
        // Not every model has every level.
        const lost = agent.effort && model.efforts && !model.efforts.includes(agent.effort);
        if (!lost || (await save("effort", null, true))) save("model", model.id);
      },
      save: "Save",
    }));
    draw();
    return [updateOffer(agent.kind, agent.engine, draw), list];
  },
  effort(agent, save, problem) {
    const list = make("div", "", make("p", "quiet waiting", "Looking for levels"));
    invoke("models_for", { agent: agent.id }).then((models) => {
      // One chosen by name isn't listed, so it gets what the first one has.
      const { efforts = [] } = models.find((model) => model.id === agent.model) ?? models[0] ?? {};
      const items = efforts.map((id) => ({ id, name: sayEffort(id) }));
      list.replaceChildren(items.length
        ? choices({ items: [{ id: null, name: `${agent.engine}'s default` }, ...items], chosen: agent.effort, label: "Effort", pick: ({ id }) => save("effort", id) })
        : make("p", "quiet", "This model has no effort levels."));
    }, problem);
    return [list];
  },
  cache: (agent, save) => [
    choices({ items: CACHES, chosen: agent.cache, label: "Cache", pick: (item) => save("cache", item.id) }),
  ],
  heartbeat(agent, save) {
    let beat = agent.heartbeat;
    return [heartbeatFields(beat, (now) => (beat = now)), button("main", () => save("heartbeat", beat), "Save")];
  },
  access(agent, save, problem) {
    let access = agent.access;
    return [accessFields(access, (now) => (access = now), problem, { kind: agent.kind, privateRecord: agent.private_transcripts }), button("main", () => save("access", access), "Save")];
  },
  memory: (agent, save, problem) => [
    ...(agent.transcripts ? [toggle("Keep the record private", refer(sayPrivate(agent)), agent.private_transcripts, (on) => save("private_transcripts", on))] : []),
    ...(agent.memory === "none" || agent.memory_addon ? [] : [reviewToggle(agent, (on) => save("background_review", on))]),
    askHelper("memory", agent.id, "Build a custom one", problem),
    bringFields("Import from another app", null, (source) => getHelp("import", agent.id, BRING, source), problem),
  ],
  extras(agent, save, problem) {
    let saved = agent;
    const change = async ({ addons, skills, wake, addon_settings, form }) => {
      const same = (one, other) => JSON.stringify(one) === JSON.stringify(other);
      for (const [addon, answers] of Object.entries(addon_settings)) {
        if (!same(answers, saved.addon_settings[addon])) await invoke("answer_addon", { form, agent: agent.id, addon, answers });
      }
      const all = { addons, skills, wake };
      for (const [set, to] of Object.entries(all)) {
        if (!same(to, saved[set]) && !(await save(set, to, true))) return;
      }
      saved = { ...all, addon_settings };
    };
    // One at a time, so the newest is what stays.
    let last = Promise.resolve();
    return [extraFields(agent, (now) => (last = last.then(() => change(now)).catch(problem)), problem, askHelper("addon", agent.id, "Make one with a helper", problem))];
  },
  wake(agent, save, problem) {
    let now = agent;
    return [wakeFields(agent, agent.addons, agent.id, (chosen) => (now = chosen), problem),
      button("main", async () => (await save("missed", now.missed, true)) && save("wake", now.wake), "Save")];
  },
  keys: (agent, save, problem) => [keyFields(agent, [], problem)],
  who(agent, save, problem, { picture, repicture }) {
    const words = box("textarea", { rows: 12, disabled: true });
    invoke("soul", { agent: agent.id }).then((soul) => Object.assign(words, { value: soul.trim(), disabled: false }), problem);
    let { name, pronouns, can_edit_self } = agent;
    const undecided = (own) => agent.up_to_them.includes(own);
    let nameLater = undecided("name");
    let later = undecided("pronouns");
    // They can change these too, so only what's different is saved.
    const saveWho = async () => {
      const renamed = !nameLater && (name !== agent.name || undecided("name"));
      if (renamed && !(await save("name", name ?? "", true))) return false;
      if (pronouns !== agent.pronouns && !(await save("pronouns", pronouns, true))) return false;
      // Saving either says it's not up to them any more.
      const own = [nameLater && "name", later && "pronouns"].filter(Boolean);
      return save("up_to_them", own, true);
    };
    return [
      make("div", "portrait-row", face(agent.name, picture), pictureFields(Boolean(picture), async (file) => {
        await invoke("change_picture", { agent: agent.id, file });
        await repicture();
      }, problem)),
      ...pickOrType({ label: refer("Their name"), value: nameLater ? "" : name, picks: [], later: nameLater || undefined, changed: (now, theirs) => ([name, nameLater] = [now, Boolean(theirs)]) }),
      ...pronounFields(pronouns, (now, theirs) => ([pronouns, later] = [now, Boolean(theirs)]), agent.helps ? undefined : later),
      field("Personality", words),
      ...(agent.helps ? [] : [toggle(refer("Let them edit this"), "", can_edit_self, (on) => (can_edit_self = on))]),
      button("main", async () => !words.disabled && (await saveWho()) && (can_edit_self === agent.can_edit_self || (await save("can_edit_self", can_edit_self, true))) && save("soul", words.value), "Save"),
    ];
  },
  told: (agent, save, problem, { show }) => [toldFields({
    load: () => invoke("told", { agent: agent.id }),
    change: (id, text) => save("prompt", [id, text], true),
    pages: { name: () => show("who"), soul: () => show("who") },
    problem,
    time: { on: agent.tell_time, about: "Starts with the next message.", changed: (on) => save("tell_time", on, true) },
    tools: {
      tools_off: agent.tools_off, web: agent.web, kind: agent.kind, changed: (set, to) => save(set, to, true),
      starts: `A change to that starts with ${agent.transcripts ? "your next message" : "their next new chat"}.`,
    },
  })],
  more: (agent, save, problem) => [make("div", "rows", ...lastRows(agent, save, problem))],
};
const NEXT_CHAT = "Starts with their next new chat.";
/** When a change starts to count. Without one, it's straight away. */
const STARTS = {
  model: NEXT_CHAT, effort: NEXT_CHAT, memory: NEXT_CHAT, extras: "Starts with your next message.", cache: NEXT_CHAT, who: "They hear about it in their next new chat.", told: NEXT_CHAT,
  keys: "Starts with your next message. Taking one away works at once.",
  access: "Taking something away works at once. Projects start with your next message, and anything else new with their next new chat.",
};

/** The sections someone has. */
function sectionsOf(agent) {
  const own = !agent.helps;
  const has = { model: agent.can_choose_model, effort: agent.can_choose_effort, cache: agent.cache, memory: own, extras: own, wake: own, keys: own, more: own };
  return ["who", "model", "effort", "extras", "access", "wake", "heartbeat", "memory", "keys", "cache", "told", "more"].filter((id) => has[id] ?? true);
}

/**
 * Opens someone's settings at a section. `find` gives them as they are now, `picture` their picture,
 * `repicture` looks at that again, and `saved` looks at everyone again.
 */
export function openAgentSettings(find, section, { picture, repicture, saved }) {
  let agent = find();
  let changed = false;
  let pane;
  const problem = (error) => pane.problem(error);
  const fresh = async () => {
    changed = false;
    await saved();
    agent = find() ?? agent;
  };
  const save = async (set, to, more) => {
    try {
      await invoke("change", { agent: agent.id, setting: { set, to } });
      changed = true;
      if (more) return true;
      await fresh();
      pane.refresh();
      return true;
    } catch (error) {
      problem(error);
      return false;
    }
  };
  const draw = (id) => {
    // The chat behind it can be with someone else.
    speakOf(agent.pronouns);
    const tools = {
      picture: picture(),
      async repicture() {
        await repicture();
        pane.refresh();
      },
      show: (other) => pane.show(other),
    };
    return make("div", "stack", ...EDITORS[id](agent, save, problem, tools), ...(STARTS[id] ? [make("p", "quiet", refer(STARTS[id]))] : []));
  };
  speakOf(agent.pronouns);
  pane = openPane(`Settings for ${agent.name}`, sectionsOf(agent).map((id) =>
    ({ id, name: refer(TITLES[id]), icon: PARTS[id], draw: () => draw(id) })), section, {
    head: () => make("div", "pane-who", face(agent.name, picture()), make("b", "", agent.name)),
    before: (id) => (changed || ["keys", "extras"].includes(id)) && fresh(),
    closed: saved,
  });
}

/** Their folder, sleep, and delete. */
function lastRows(agent, save, problem) {
  const row = (picture, name, about, act) =>
    button("row", act, icon(picture), make("span", "", make("b", "", name), about && make("small", "", refer(about))), icon("next"));
  const sleep = () => save("asleep", !agent.asleep);
  return [
    row("folder", refer("Open their folder"), "", () => invoke("open_folder", { agent: agent.id }).catch(problem)),
    agent.asleep ? row("wake", "Wake up", "", sleep)
      : row("sleep", "Put to sleep", "Everything they have is kept. Nothing runs until you wake them.", sleep),
    row("remove", "Delete", "Permanent.", () => sureToDelete(agent)),
  ];
}

/** Asks before deleting someone. */
function sureToDelete(agent) {
  const wrong = make("p", "wrong");
  wrong.setAttribute("role", "alert");
  wrong.hidden = true;
  const keep = button("quiet-button", () => closeBox(), `Keep ${agent.name}`);
  const go = button("no", async () => {
    go.disabled = keep.disabled = true;
    try {
      await invoke("delete", { agent: agent.id });
      closeBox();
      dispatchEvent(new CustomEvent("agent-deleted", { detail: agent.id }));
    } catch (error) {
      wrong.textContent = String(error);
      wrong.hidden = false;
      go.disabled = keep.disabled = false;
    }
  }, icon("remove"), "Delete");
  askInBox(`Delete ${agent.name}?`,
    make("p", "", make("b", "", "This is permanent. "), refer("Their memory, keepsakes, past chats and everything in their folder go too, and so do any helpers made for them.")),
    wrong, make("div", "answers", go, keep));
  keep.focus();
}
