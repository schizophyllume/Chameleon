// The Settings window. Each section is a name, an icon and a function that draws it.
import { icon } from "./icons.js";
import { keySettings } from "./keys.js";
import { box, button, field, iconButton, invoke, make, pronounFields, toggle } from "./parts.js";
import { programSettings } from "./programs.js";
import { chosen, say } from "./say.js";
import { lookSettings } from "./theme.js";

const dialog = document.getElementById("settings");

function wordSettings(problem, changed) {
  const one = box("input", { value: chosen.agent, autocomplete: "off", maxLength: 40 });
  const many = box("input", { value: chosen.agents, autocomplete: "off", maxLength: 40 });
  const you = box("input", { value: chosen.user, autocomplete: "off", maxLength: 40 });
  const example = make("p", "example");
  const said = make("p", "example");
  let ownPlural = chosen.agents !== `${chosen.agent}s`;
  let saving;
  const show = () => {
    example.textContent = say("“Make a new agent, or talk to one of your agents.”");
    said.textContent = `“This message is from your ${chosen.user}.”`;
  };
  const update = () => {
    if (!ownPlural) many.value = one.value.trim() ? `${one.value.trim()}s` : "";
    chosen.agent = one.value.trim() || "agent";
    chosen.agents = many.value.trim() || "agents";
    chosen.user = you.value.trim() || "user";
    show();
    changed();
    clearTimeout(saving);
    saving = setTimeout(() => invoke("save_words", { chosen }).catch(problem), 400);
  };
  one.addEventListener("input", update);
  many.addEventListener("input", () => {
    ownPlural = Boolean(many.value.trim());
    update();
  });
  you.addEventListener("input", update);
  show();
  return make("div", "stack",
    make("div", "pair", field("One of them", one), field("More than one", many)),
    example,
    field(say("You, when agents hear about you"), you),
    said,
    button("quiet-button", () => {
      [one.value, many.value, you.value, ownPlural] = ["agent", "agents", "user", false];
      update();
    }, "Use the usual words"));
}

function startSettings(problem) {
  const place = make("div", "stack", make("p", "quiet waiting", "Checking"));
  invoke("starts_at_login").then((on) => {
    place.replaceChildren(toggle("Start when I log in", "Heartbeats keep going without this window.", on, async (wanted, input) => {
      input.disabled = true;
      try {
        await invoke("set_start_at_login", { on: wanted });
      } catch (error) {
        input.checked = !wanted;
        problem(error);
      }
      input.disabled = false;
    }));
  }, (error) => place.replaceChildren(make("p", "wrong", String(error))));
  return place;
}

/** The user's name and pronouns. `changed` gets both, with null for empty. */
export function youFields(you, changed) {
  const now = { ...you };
  const name = box("input", { value: now.name ?? "", autocomplete: "off", maxLength: 60 });
  name.addEventListener("input", () => changed(Object.assign(now, { name: name.value.trim() || null })));
  return [field("What they call you", name), ...pronounFields(now.pronouns, (pronouns) => changed(Object.assign(now, { pronouns })))];
}

function youSettings(problem) {
  const place = make("div", "stack");
  let saving;
  invoke("you").then((you) => place.replaceChildren(
    ...youFields(you, (now) => {
      clearTimeout(saving);
      saving = setTimeout(() => invoke("save_you", { you: now }).catch(problem), 400);
    }),
    make("p", "quiet", "Starts with each new chat."),
  ), problem);
  return place;
}

export const projectsToggle = (on, changed) => toggle("Show the Projects tab",
  "Claude Code or Codex in your folders, a session at a time, with their own tools and your settings for them.", on, changed);

function projectSettings(problem, changed) {
  const place = make("div", "stack", make("p", "quiet waiting", "Checking"));
  const warning = make("p", "quiet", "Turning it off stops any that are working. Nothing's deleted.");
  invoke("overview").then(({ projects }) => {
    warning.hidden = !projects;
    place.replaceChildren(projectsToggle(Boolean(projects), async (on, input) => {
      input.disabled = true;
      try {
        await invoke("use_projects", { on });
        warning.hidden = !on;
        changed();
      } catch (error) {
        input.checked = !on;
        problem(error);
      }
      input.disabled = false;
    }), warning);
  }, problem);
  return place;
}

const SECTIONS = {
  Look: ["look", lookSettings],
  You: ["person", youSettings],
  Keys: ["key", keySettings],
  Projects: ["code", projectSettings],
  Programs: ["power", programSettings],
  Words: ["words", wordSettings],
  "Start-up": ["spark", startSettings],
};

/** `changed` is called when something the rest of the window shows is different. */
export function openSettings(changed, section = "Look") {
  openPane("Settings", Object.entries(SECTIONS).map(([name, [picture, draw]]) =>
    ({ id: name, name, icon: picture, draw: (problem) => draw(problem, changed) })), section);
}

/**
 * A box with sections down the side. Each has an `id`, a `name`, an `icon`, and `draw`, which gets
 * where to say what's wrong. `head` gives what's above them, `before` runs before another one opens,
 * and `closed` after it all closes.
 */
export function openPane(label, sections, start, { head, before, closed } = {}) {
  const wrong = make("p", "wrong");
  wrong.setAttribute("role", "alert");
  const problem = (error) => {
    wrong.textContent = String(error);
    wrong.hidden = !error;
  };
  const tabs = make("div", "sections");
  const page = make("div", "page");
  const saved = make("p", "saved", icon("check"), "Saved");
  saved.setAttribute("role", "status");
  /** Pages with something that isn't saved yet, for when they're opened again. */
  const kept = new Map();
  let now, inside, hiding;
  let unsaved = false;
  const show = (id) => {
    if (unsaved && id !== now) kept.set(now, inside);
    const section = sections.find((one) => one.id === id);
    unsaved = kept.has(id);
    inside = kept.get(id) ?? section.draw(problem);
    kept.delete(id);
    wrong.hidden = true;
    const focused = tabs.contains(document.activeElement);
    tabs.replaceChildren(...(head ? [head()] : []), ...sections.map((one) => {
      const tab = button("row", async () => {
        await before?.(now);
        show(one.id);
      }, icon(one.icon), one.name);
      tab.setAttribute("aria-current", one.id === id);
      return tab;
    }));
    if (focused) tabs.querySelector('[aria-current="true"]').focus();
    page.replaceChildren(make("h2", "", section.name), inside, wrong);
    if (id !== now) page.scrollTop = 0;
    now = id;
  };
  // Only a page with a Save button of its own has anything to lose.
  const touched = ({ target }) => {
    if (inside.querySelector(":scope > .main") && inside.contains(target) && !target.closest(".main")) unsaved = true;
  };
  page.addEventListener("input", touched);
  page.addEventListener("click", (event) => event.target.closest("button") && touched(event));
  const close = iconButton("close", "Close settings", () => dialog.close());
  close.classList.add("dialog-close");
  dialog.setAttribute("aria-label", label);
  dialog.replaceChildren(tabs, page, saved, close);
  saved.hidden = true;
  show(start);
  // A click outside the box lands on the dialog itself.
  dialog.onclick = (event) => event.target === dialog && !unsaved && dialog.close();
  dialog.onclose = () => closed?.();
  dialog.showModal();
  tabs.querySelector('[aria-current="true"]').focus();
  return {
    show, problem,
    /** Draws the page again after something was saved, and says so. */
    refresh() {
      unsaved = false;
      show(now);
      saved.hidden = false;
      clearTimeout(hiding);
      hiding = setTimeout(() => (saved.hidden = true), 1800);
    },
  };
}
