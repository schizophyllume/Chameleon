// Installing, updating and signing in to what an agent runs on.
import { icon } from "./icons.js";
import { button, iconButton, invoke, make } from "./parts.js";

const { Channel } = window.__TAURI__.core;

/** Does a step, showing how it's going in `place`. Ends when it's done, or fails. */
async function work(place, part, step, title) {
  const bar = make("div", "loading", make("i"));
  const said = make("small");
  place.replaceChildren(make("div", "setting-up", make("b", "", title), bar, said));
  const progress = new Channel();
  progress.onmessage = ({ kind, done, total, text }) => {
    if (kind === "said") return (said.textContent = text);
    if (!total) return;
    bar.classList.add("known");
    bar.firstChild.style.width = `${(done / total) * 100}%`;
    said.textContent = `${Math.round(done / 1e6)} of ${Math.round(total / 1e6)} MB`;
  };
  await invoke("set_up", { part, step, progress });
}

/**
 * What's left to do for a part, one button at a time. `need` is from the `need` command, and
 * `changed` gets what's needed after each step, or null when it's ready.
 */
export function setUp({ part, name, need, changed }) {
  const place = make("div", "stack");
  const draw = (wrong) => {
    if (!need) {
      place.replaceChildren(make("div", "setting-up done", icon("check"), make("b", "", `${name[0].toUpperCase()}${name.slice(1)} is ready`),
        ...(part === "antigravity" ? [make("small", "", "Run agy in a terminal once, to sign in.")] : [])));
      return;
    }
    const install = need.do === "install";
    place.replaceChildren(
      ...(install ? [make("p", "quiet", `From ${need.from}, into ${need.to}.`)] : []),
      ...(wrong ? [make("p", "wrong", String(wrong))] : []),
      button("main", async () => {
        try {
          await work(place, part, need.do, install ? `Installing ${name}` : "Waiting for your browser");
          need = await invoke("need", { part });
          changed(need);
          draw();
        } catch (error) {
          draw(error);
        }
      }, icon(install ? "download" : "key"), wrong ? "Try again" : install ? "Install" : "Sign in"));
  };
  draw();
  return place;
}

/** The update a part has, or nothing. Not being able to look isn't a problem worth showing. */
const findNewer = (part) => invoke("newer", { part }).catch(() => null);

/** An offer to update a part. `updated` is called after, and `hide` if there's a way to say no. */
function offer(part, name, { newest, installed }, updated, hide) {
  const place = make("div", "offer");
  const draw = (wrong) => place.replaceChildren(
    icon("update"),
    make("p", "", make("b", "", `${name} ${newest} is out.`), ` You have ${installed}.`, ...(wrong ? [make("span", "wrong", String(wrong))] : [])),
    button("main", async () => {
      try {
        await work(place, part, "update", `Updating ${name}`);
        // An updater can finish happily without doing anything, such as for a slower channel.
        const still = await findNewer(part);
        if (still) return draw(`It still says ${still.installed} after updating.`);
        place.remove();
        updated?.();
      } catch (error) {
        draw(error);
      }
    }, "Update"),
    ...(hide ? [iconButton("close", "Not now", () => {
      place.remove();
      hide();
    })] : []));
  draw();
  return place;
}

/** An offer to update an engine, if there's a newer one. */
export function updateOffer(part, name, updated) {
  const place = make("div");
  findNewer(part).then((newer) => newer && place.append(offer(part, name, newer, updated)));
  return place;
}

const NAMES = { claude: "Claude Code", codex: "Codex", antigravity: "Antigravity" };
const looked = new Map();
const DAY = 24 * 60 * 60 * 1000;

/** Offers updates for whatever the user's agents run on, once a day, until they say not now. */
export function offerUpdates(place, kinds) {
  for (const part of new Set(kinds)) {
    if (!NAMES[part] || Date.now() - (looked.get(part) ?? 0) < DAY) continue;
    looked.set(part, Date.now());
    findNewer(part).then((newer) => {
      place.querySelector(`[data-part="${part}"]`)?.remove();
      const said = `not-now-${part}`;
      if (!newer || localStorage.getItem(said) === newer.newest) return;
      const banner = offer(part, NAMES[part], newer, null, () => localStorage.setItem(said, newer.newest));
      banner.dataset.part = part;
      place.append(banner);
    });
  }
}

/** Offers to start again once Chameleon itself was updated. */
export function offerRestart(place, updated) {
  const shown = place.querySelector("[data-part=chameleon]");
  if (!updated || shown) return updated || shown?.remove();
  const banner = make("div", "offer");
  banner.dataset.part = "chameleon";
  const words = make("p", "", make("b", "", "Chameleon was updated."), " Restarting ends any chats that are going.");
  const go = button("main", async () => {
    go.disabled = true;
    try {
      await invoke("restart");
    } catch (error) {
      words.append(make("span", "wrong", ` ${error}`));
      go.disabled = false;
    }
  }, "Restart");
  banner.append(icon("update"), words, go);
  place.append(banner);
}
