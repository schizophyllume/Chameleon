// The user's keys: where they're kept, adding them, and who can use which.
import { icon } from "./icons.js";
import { box, button, choices, field, iconButton, invoke, make, toggle } from "./parts.js";
import { closePopUp, popUp } from "./popup.js";
import { either } from "./reach.js";
import { refer, say } from "./say.js";
import { askInBox } from "./side.js";

const { Channel } = window.__TAURI__.core;
const PLACES = { bearer: "The usual way", header: "In a header", address: "In the address" };
const usual = { header: { name: "Authorization", before: "Bearer " } };

/** Where one is, in a few words. */
const about = ({ site, entry }) => (!site ? "Handed to their commands, so they can read it"
  : `${site.replace("https://", "")}, in ${entry ? "your keyring" : "the vault"}`);

function wrongLine() {
  const wrong = make("p", "wrong");
  wrong.setAttribute("role", "alert");
  wrong.hidden = true;
  const problem = (error) => {
    wrong.textContent = refer(String(error));
    wrong.hidden = !error;
  };
  return [wrong, problem];
}

/** Where a key goes. Reads `now`, and keeps `site` and `place` in it up to date. */
function placeFields(now, name) {
  const is = (kind) => now.place[kind];
  let way = is("address") ? "address" : is("header").name === "Authorization" && is("header").before === "Bearer " ? "bearer" : "header";
  let held = false;
  const site = box("input", { value: now.site ?? "", placeholder: "https://api.example.com", autocomplete: "off", spellcheck: false });
  const title = box("input", { value: is("header")?.name ?? is("address")?.name ?? "", autocomplete: "off", spellcheck: false, maxLength: 60 });
  const before = box("input", { value: is("header")?.before ?? "", autocomplete: "off", spellcheck: false, maxLength: 40, placeholder: "Nothing" });
  const named = field("Its name there", title);
  const front = field("Before the key", before);
  const pair = make("div", "pair", named, front);
  const read = () => {
    now.site = held ? null : site.value.trim();
    now.place = way === "bearer" ? usual
      : way === "header" ? { header: { name: title.value.trim(), before: before.value } } : { address: { name: title.value.trim() } };
  };
  const draw = () => {
    pair.hidden = way === "bearer";
    front.hidden = way !== "header";
    read();
  };
  for (const input of [site, title, before]) input.addEventListener("input", read);
  const goes = make("div", "stack",
    field("The only site it goes to", site),
    make("div", "field", make("span", "", "How the site wants it"), either("How the site wants it", PLACES, way, (now) => {
      [way, title.value, before.value] = [now, now === "address" ? "key" : "", ""];
      draw();
    }), make("small", "", "Its API guide says. The usual way is Authorization: Bearer.")),
    pair);
  draw();
  return make("div", "stack", goes,
    toggle("A program has to hold it", refer(`Their commands get it as $${name || "NAME"}, so they can read it. It stays in your keyring.`), false, (on) => {
      held = on;
      goes.hidden = on;
      read();
    }));
}

/** What's missing from a key's place, or nothing. */
const lacks = ({ site, place }) => (site === "" ? "Which site does it go to?" : site && !(place.header ?? place.address).name ? "What's it called there?" : "");

function addKey(agents, done) {
  const now = { site: "", place: usual };
  const name = box("input", { placeholder: "GOVEE_KEY", autocomplete: "off", spellcheck: false, maxLength: 64 });
  const value = box("input", { type: "password", autocomplete: "off" });
  const [wrong, problem] = wrongLine();
  const where = make("div");
  const draw = () => where.replaceChildren(placeFields(now, name.value));
  name.addEventListener("input", () => {
    const at = name.selectionStart;
    name.value = name.value.toUpperCase().replace(/[^A-Z0-9_]/g, "_");
    name.setSelectionRange(at, at);
  });
  name.addEventListener("change", async () => {
    const known = await invoke("known_site", { name: name.value });
    if (known && !now.site) [now.site, now.place] = known;
    draw();
  });
  draw();
  const add = button("main", async () => {
    const missing = !name.value ? "What's it called?" : !value.value.trim() ? "Paste the key." : lacks(now);
    if (missing) return problem(missing);
    add.disabled = true;
    try {
      await invoke("add_key", { new: { name: name.value, agents, ...now }, value: value.value });
      closePopUp();
      done();
    } catch (error) {
      problem(error);
    }
    add.disabled = false;
  }, "Add");
  const all = make("div", "stack", make("div", "pair", field("Name", name), field("Key", value)), where);
  all.addEventListener("input", () => problem(""));
  popUp("Add a key", null, all, wrong, add);
  name.focus();
}

/** Brings keys in from another app's `.env` file. Only their names get here. */
async function bringKeys(agents, done, failed) {
  let file;
  let found;
  try {
    file = await window.__TAURI__.dialog.open({ title: "Pick a .env file" });
    if (!file) return;
    found = await invoke("keys_in", { file });
  } catch (error) {
    return failed(error);
  }
  const picked = new Map();
  const [wrong, problem] = wrongLine();
  const add = button("main", async () => {
    if (!picked.size) return problem("Pick at least one.");
    const missing = [...picked].find(([, now]) => lacks(now));
    if (missing) return problem(`${missing[0]}: ${lacks(missing[1])}`);
    add.disabled = true;
    try {
      await invoke("bring_keys", { file, picked: [...picked].map(([name, now]) => ({ name, agents, ...now })) });
      closePopUp();
      done();
    } catch (error) {
      problem(error);
      done();
    }
    add.disabled = false;
  }, "Bring them in");
  const row = ({ name, taken, site, place }) => {
    if (taken) return make("div", "row", make("span", "", make("b", "", name), make("small", "", "Already here")));
    const inside = make("div", "inside stack");
    inside.hidden = true;
    const made = make("div", "stack", toggle(name, "", false, (on) => {
      problem("");
      inside.hidden = !on;
      if (!on) return picked.delete(name);
      picked.set(name, { site: site ?? "", place });
      inside.replaceChildren(placeFields(picked.get(name), name));
    }), inside);
    return made;
  };
  const keys = found.filter((one) => one.is_key);
  const rest = found.filter((one) => !one.is_key);
  const others = make("details", "fold", make("summary", "", icon("next"), `Everything else in it (${rest.length})`), make("div", "stack", ...rest.map(row)));
  const list = make("div", "stack", ...keys.map(row), ...(rest.length ? [others] : []));
  list.addEventListener("input", () => problem(""));
  popUp("Which ones?", null, list,
    make("small", "", say("They stay in that file too, where an agent who runs commands can still read them. Once everything works, take them out of it.")), wrong, add);
}

const FACTS = [
  "The vault has an account to itself. Nobody can log in to it, and other programs can't open what it keeps.",
  "An agent asks for something to be sent with a key. The vault adds the key, sends it, and gives back only the answer.",
  "Each key only goes to the site you pick. To change the site, you paste the key again.",
  "It can't stop an agent from using a key you gave them, or anyone who has your admin password.",
];

/** Installs the vault and moves in what it can. `done` gets what had to stay. */
async function installVault(place, done) {
  const said = make("small");
  place.replaceChildren(make("div", "setting-up", make("b", "", "Waiting for your admin password"), make("div", "loading", make("i")), said));
  const progress = new Channel();
  progress.onmessage = ({ text }) => text && (said.textContent = text);
  await invoke("change_vault", { install: true, progress });
  done(await invoke("move_keys"));
}

/** The first thing to pick: the vault, or the keyring. */
function pickPlace(place, done, keyring) {
  let chosen = "vault";
  const [wrong, problem] = wrongLine();
  const draw = () => place.replaceChildren(
    choices({
      label: "Where to keep keys", chosen, pick: ({ id }) => {
        chosen = id;
        go.lastChild.textContent = chosen === "vault" ? "Set up the vault" : "Use my keyring";
      },
      items: [
        { id: "vault", icon: "ask", name: "A locked vault", about: say("An account of its own on this computer holds them. An agent can use a key but never see it, even one you've let loose. Asks for your admin password once.") },
        { id: "keyring", icon: "key", name: "Your keyring", about: say("Nothing to install. Agents aren't shown your keys, but one who runs commands as you could still dig them out.") },
      ],
    }),
    make("details", "fold", make("summary", "", icon("next"), "How the vault works"), make("ul", "facts", ...FACTS.map((fact) => make("li", "", say(fact))))),
    wrong, go);
  const go = button("main", async () => {
    if (chosen === "keyring") return keyring();
    try {
      await installVault(place, done);
    } catch (error) {
      draw();
      problem(error);
    }
  }, make("span", "", "Set up the vault"));
  draw();
}

/** Everything about keys, for one agent or for all of them. `all` is every agent, by ID and name. */
export function keyFields(agent, all, problem) {
  const place = make("div", "stack keys", make("p", "quiet waiting", "Checking"));
  let note = "";
  let keyringIsFine = false;
  const setUp = () => pickPlace(place, (stayed) => {
    note = stayed.length ? `${stayed.join(", ")} stayed in your keyring. The vault only takes keys that go to an https:// site.` : "";
    look();
  }, () => {
    keyringIsFine = true;
    look();
  });
  const give = async (name, agents, input) => {
    try {
      await invoke("give_key", { name, agents });
      await look();
    } catch (error) {
      if (input) input.checked = !input.checked;
      problem(error);
    }
  };
  const remove = (name) => ask(`Remove ${name}?`, say("Every agent loses it. The site still takes this key until you cancel it there."), "Remove", () => invoke("remove_key", { name }));
  const ask = (title, words, yes, act) => {
    const [wrong, failed] = wrongLine();
    const go = button("no", async () => {
      go.disabled = true;
      try {
        await act();
        document.getElementById("sure").close();
        look();
      } catch (error) {
        failed(error);
        go.disabled = false;
      }
    }, icon("remove"), yes);
    const keep = button("quiet-button", () => document.getElementById("sure").close(), "Keep it");
    askInBox(title, make("p", "", words), wrong, make("div", "answers", go, keep));
    keep.focus();
  };
  const row = (key) => {
    const bin = iconButton("remove", `Remove ${key.name}`, () => remove(key.name));
    if (agent) {
      const others = key.agents.filter((id) => id !== agent.id);
      const mine = toggle(key.name, refer(about(key)), key.agents.includes(agent.id), (on, input) => give(key.name, on ? [...others, agent.id] : others, input));
      return make("div", "with-more", mine, bin);
    }
    const chips = make("div", "chips", ...all.map(({ id, name }) => {
      const on = key.agents.includes(id);
      const chip = button("chip", () => give(key.name, on ? key.agents.filter((one) => one !== id) : [...key.agents, id]), name);
      chip.setAttribute("aria-pressed", on);
      return chip;
    }));
    return make("div", "a-key", make("div", "with-more", make("span", "", make("b", "", key.name), make("small", "", refer(about(key), "they/them"))), bin), chips);
  };
  const status = (vault) => {
    if (vault === "ready") return make("div", "kept", icon("ask"), make("span", "", say("New keys go in the vault. Agents can use them, but not see them.")));
    if (vault === "old") return make("div", "kept", icon("problem"), make("span", "", "The vault isn't answering, or needs an update. Your keys stay in it."), button("quiet-button", setUp, "Fix it"));
    return make("div", "kept", icon("key"), make("span", "", say("Keys are in your keyring. An agent who runs commands as you could dig one out.")),
      ...(vault === "not-installed" ? [button("quiet-button", setUp, "Set up a vault")] : []));
  };
  async function look() {
    try {
      const { vault, keys, problem: broken } = await invoke("keys");
      problem(broken ?? "");
      if (!keys.length && vault === "not-installed" && !keyringIsFine) return setUp();
      const agents = agent ? [agent.id] : [];
      place.replaceChildren(status(vault), ...(note ? [make("p", "quiet", note)] : []), ...keys.map(row),
        make("div", "chips", button("main", () => addKey(agents, look), icon("plus"), "Add a key"),
          button("quiet-button", () => bringKeys(agents, look, problem), icon("file"), "Bring in from a .env")),
        ...(!agent && ["ready", "old"].includes(vault) ? [button("quiet-button", () => ask("Remove the vault?", make("span", "", make("b", "", "This is permanent. "), "Every key in it goes too. Asks for your admin password."),
          "Remove", () => invoke("change_vault", { install: false, progress: new Channel() })), "Remove the vault")] : []));
    } catch (error) {
      problem(error);
    }
  }
  look();
  return place;
}

/** The same, in the Settings window. */
export function keySettings(problem) {
  const place = make("div");
  invoke("overview").then(({ agents }) => place.replaceChildren(keyFields(null, agents.filter((one) => !one.helps && !one.broken), problem)), problem);
  return place;
}
