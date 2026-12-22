// The user's own programs: their switches beside the agents, and choosing them in Settings.
import { icon } from "./icons.js";
import { box, button, choices, field, iconButton, invoke, make } from "./parts.js";

const place = document.getElementById("programs");
const STATES = { off: "Off", starting: "Starting", on: "On", stopping: "Closing" };

/** `changed` looks at how things are again, and `open` shows the settings. */
export function drawPrograms(programs, running, changed, problem, open) {
  if (programs.Err) {
    const row = button("nav-row", open, icon("problem"), make("span", "", "Programs"));
    row.title = programs.Err;
    place.replaceChildren(row);
    return;
  }
  const focused = place.contains(document.activeElement) && document.activeElement.dataset.program;
  place.replaceChildren(...programs.Ok.map(({ program: { name }, state, problem: why }) => {
    // They can keep running without Chameleon, and nothing else knows.
    const words = running ? why ?? STATES[state] : "Can't tell";
    const input = box("input", { type: "checkbox", checked: state === "on" || state === "starting" });
    input.setAttribute("role", "switch");
    input.setAttribute("aria-label", `${name}: ${words}`);
    input.dataset.program = name;
    input.disabled = !running || state === "stopping";
    input.addEventListener("change", async () => {
      input.disabled = true;
      await invoke("switch_program", { program: name, on: input.checked }).catch(problem);
      await changed();
      // If nothing changed, that didn't draw it again.
      input.disabled = false;
      input.checked = state === "on" || state === "starting";
    });
    const row = make("label", `program ${why ? "trouble" : state}`, make("i"),
      make("span", "", make("b", "", name), make("small", "", words)), input);
    row.title = `${name}: ${words}`;
    return row;
  }));
  if (focused) place.querySelector(`[data-program="${CSS.escape(focused)}"]`)?.focus();
}

/** Choosing programs, for Settings. */
export function programSettings(problem, changed) {
  const page = make("div", "stack", make("p", "quiet waiting", "Looking"));
  let programs = [];

  async function save(now) {
    try {
      await invoke("save_programs", { programs: now });
      changed();
      await showList();
    } catch (error) {
      problem(error);
    }
  }

  async function showList() {
    const { programs: found } = await invoke("overview");
    if (found.Err) return page.replaceChildren(make("p", "wrong", found.Err));
    programs = found.Ok.map(({ program }) => program);
    page.replaceChildren(
      make("p", "quiet", "Switches for anything you run beside Chameleon, such as a game or a bot. They show whether it's really running."),
      ...(programs.length ? [make("ul", "folders", ...found.Ok.map(({ program, state }, at) => {
        const edit = iconButton("edit", `Change ${program.name}`, () => showForm(program, at));
        if (state !== "off") Object.assign(edit, { disabled: true, title: "Turn it off to change it" });
        return make("li", "", icon("power"),
          make("span", "", make("b", "", program.name), make("small", "", program.service ?? program.start)),
          make("span", "row-buttons", edit,
            iconButton("remove", `Take away ${program.name}. This doesn't close it.`, () => save(programs.filter((_, other) => other !== at)))));
      }))] : []),
      button("add", showKinds, icon("plus"), "Add a program"));
  }

  const top = (title, back) => make("div", "sheet-top", iconButton("back", "Back", back), make("h2", "", title));

  async function showKinds() {
    page.replaceChildren(make("p", "quiet waiting", "Looking for services"));
    const services = await invoke("services").catch((error) => {
      problem(error);
      return [];
    });
    if (!services.length) return showForm({ name: "", start: "" });
    page.replaceChildren(top("What is it?", showList), choices({
      label: "What is it?", pick: ({ id }) => (id === "command" ? showForm({ name: "", start: "" }) : showServices(services)),
      items: [
        { id: "service", icon: "server", name: "A service I already have", about: "Something systemd looks after" },
        { id: "command", icon: "command", name: "Something else", about: "A game, script or app, started with a command" },
      ],
    }));
  }

  function showServices(services) {
    page.replaceChildren(top("Which service?", showKinds), choices({
      label: "Service",
      items: services.map(({ id, about, own }) => ({ id, name: id.replace(/\.service$/, ""), about: own ? about : `${about} (came with your system)` })),
      pick: ({ id, name }) => showForm({ name, service: id }),
    }));
  }

  /** `at` is its place in the list if it's already there. */
  function showForm(program, at) {
    const name = box("input", { value: program.name, autocomplete: "off", maxLength: 60 });
    const start = box("input", { value: program.start ?? "", autocomplete: "off", spellcheck: false });
    const process = box("input", { value: program.process ?? "", autocomplete: "off", spellcheck: false });
    let folder = program.folder ?? null;
    const where = button("quiet-button", async () => {
      folder = (await window.__TAURI__.dialog.open({ directory: true }).catch(problem)) ?? folder;
      drawFolder();
    });
    const drawFolder = () => where.replaceChildren(icon("folder"), folder ?? "Your home folder");
    drawFolder();
    const running = make("div");
    const pickRunning = button("link", async () => {
      const names = await invoke("running").catch(problem);
      if (names) running.replaceChildren(choices({
        label: "What's running", items: names.map((id) => ({ id, name: id, about: "" })),
        pick({ id }) {
          process.value = id;
          running.replaceChildren();
        },
      }));
    }, "Pick from what's running now");
    const command = [
      field("The command that starts it", start),
      make("div", "field", make("span", "", "Where it runs"), make("div", "", where)),
      field("Its process name", process, "Only if the command opens something else and finishes, like Steam does."),
      pickRunning, running,
    ];
    const done = button("main", () => {
      const made = program.service ? { name: name.value.trim(), service: program.service } : {
        name: name.value.trim(), start: start.value.trim(), folder, process: process.value.trim() || null,
      };
      save(at === undefined ? [...programs, made] : programs.map((old, other) => (other === at ? made : old)));
    }, at === undefined ? "Add it" : "Save");
    page.replaceChildren(top(at === undefined ? "Add a program" : program.name, showList),
      field("Name", name), ...(program.service ? [make("p", "quiet", program.service)] : command), done);
    name.focus();
  }

  showList().catch(problem);
  return page;
}
