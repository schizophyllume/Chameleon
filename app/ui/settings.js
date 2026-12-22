// The Settings window. Each section is a name, an icon and a function that draws it.
import { icon } from "./icons.js";
import { box, button, field, iconButton, invoke, make, pronounFields, toggle } from "./parts.js";
import { programSettings } from "./programs.js";
import { chosen, say } from "./say.js";
import { lookSettings } from "./theme.js";

const dialog = document.getElementById("settings");

function wordSettings(problem, changed) {
  const one = box("input", { value: chosen.agent, autocomplete: "off", maxLength: 40 });
  const many = box("input", { value: chosen.agents, autocomplete: "off", maxLength: 40 });
  const example = make("p", "example");
  let ownPlural = chosen.agents !== `${chosen.agent}s`;
  let saving;
  const show = () => (example.textContent = say("“Make a new agent, or talk to one of your agents.”"));
  const update = () => {
    if (!ownPlural) many.value = one.value.trim() ? `${one.value.trim()}s` : "";
    chosen.agent = one.value.trim() || "agent";
    chosen.agents = many.value.trim() || "agents";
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
  show();
  return make("div", "stack",
    make("div", "pair", field("One of them", one), field("More than one", many)),
    example,
    button("quiet-button", () => {
      [one.value, many.value, ownPlural] = ["agent", "agents", false];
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
  Projects: ["code", projectSettings],
  Programs: ["power", programSettings],
  Words: ["words", wordSettings],
  "Start-up": ["spark", startSettings],
};

/** `changed` is called when something the rest of the window shows is different. */
export function openSettings(changed, section = "Look") {
  const wrong = make("p", "wrong");
  wrong.setAttribute("role", "alert");
  wrong.hidden = true;
  const problem = (error) => {
    wrong.textContent = String(error);
    wrong.hidden = false;
  };
  const tabs = make("div", "sections");
  const page = make("div", "page");
  const show = (name) => {
    wrong.hidden = true;
    for (const tab of tabs.children) tab.setAttribute("aria-current", tab.dataset.name === name);
    page.replaceChildren(make("h2", "", name), SECTIONS[name][1](problem, changed), wrong);
  };
  tabs.append(...Object.entries(SECTIONS).map(([name, [picture]]) => {
    const tab = button("row", () => show(name), icon(picture), name);
    tab.dataset.name = name;
    return tab;
  }));
  const close = iconButton("close", "Close settings", () => dialog.close());
  close.classList.add("dialog-close");
  dialog.replaceChildren(tabs, page, close);
  show(section);
  dialog.showModal();
}
// A click outside the box lands on the dialog itself.
dialog.addEventListener("click", (event) => event.target === dialog && dialog.close());
