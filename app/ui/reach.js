// Who can reach someone, and where they listen: two parts of an add-on's form.
import { icon } from "./icons.js";
import { box, button, iconButton, make } from "./parts.js";
import { refer } from "./say.js";

const NOWHERE = "none";
const EVERYWHERE = "all";
const MOST = 8;

/** A few choices side by side. */
export function either(label, names, value, changed) {
  const place = make("div", "either");
  place.setAttribute("role", "group");
  place.setAttribute("aria-label", label);
  const draw = () => {
    for (const [at, id] of Object.keys(names).entries()) place.children[at].setAttribute("aria-pressed", id === value);
  };
  place.append(...Object.entries(names).map(([id, name]) => button("", () => {
    value = id;
    draw();
    changed(id);
  }, name)));
  draw();
  return place;
}

/**
 * A search box. Matches from `options()` show at once, and `more` can look for others. Each has an
 * `id`, `name` and `group`.
 */
function finder(label, picture, options, pick, more) {
  const input = box("input", { placeholder: label, autocomplete: "off", spellcheck: false });
  input.setAttribute("aria-label", label);
  const list = make("div", "matches");
  list.hidden = true;
  let others = [];
  let shown = [];
  let at = 0;
  let asked = 0;
  let wait;
  /** Until they're looking again, so it isn't in the way of what's below. */
  let isDone = false;
  const draw = (state) => {
    const words = input.value.trim().toLowerCase();
    // With a search, the options are only for naming who's picked.
    const mine = (more ? [] : options()).filter(({ name, group }) => `${name} ${group ?? ""}`.toLowerCase().includes(words));
    // What starts with it comes first.
    mine.sort((a, b) => b.name.replace("#", "").toLowerCase().startsWith(words) - a.name.replace("#", "").toLowerCase().startsWith(words));
    shown = [...others, ...mine].slice(0, MOST);
    at = Math.min(at, Math.max(shown.length - 1, 0));
    list.replaceChildren(...shown.map((one, row) => {
      const made = button("match", () => choose(one), make("span", "", one.name), make("small", "", one.group ?? ""));
      made.tabIndex = -1;
      made.classList.toggle("now", row === at);
      return made;
    }));
    const left = mine.length + others.length - shown.length;
    const said = state || (shown.length ? left > 0 && `${left} more. Keep typing to find them.` : words && "Nothing matches that.");
    if (said) list.append(make("small", state ? "waiting" : "", said));
    list.hidden = isDone || document.activeElement !== input || !list.childElementCount;
  };
  const choose = (one) => {
    input.value = "";
    others = [];
    at = 0;
    asked++;
    isDone = true;
    pick(one);
    draw();
  };
  const look = () => {
    clearTimeout(wait);
    const mine = ++asked;
    others = [];
    at = 0;
    const words = input.value.trim();
    if (!more || !words) return draw();
    draw("Looking");
    wait = setTimeout(async () => {
      const found = await more(words);
      if (mine !== asked) return;
      others = found;
      draw();
    }, 250);
  };
  const open = (act) => () => {
    isDone = false;
    act();
  };
  input.addEventListener("input", open(look));
  for (const kind of ["focus", "click"]) input.addEventListener(kind, open(() => draw()));
  // Not before a click that ends it is over, or what's clicked could move.
  input.addEventListener("blur", () => setTimeout(() => draw(), 200));
  // So the box keeps the focus while something is pressed.
  list.addEventListener("mousedown", (event) => event.preventDefault());
  input.addEventListener("keydown", (event) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (step && shown.length) at = (at + step + shown.length) % shown.length;
    else if (event.key === "Enter" && !list.hidden && shown[at]) choose(shown[at]);
    else if (event.key === "Escape" && !list.hidden) isDone = true;
    else return;
    event.preventDefault();
    if (step) isDone = false;
    draw();
  });
  return { place: make("div", "finder", make("div", "search", icon(picture), input), list), draw };
}

/** Everyone who isn't here is `id`, as it's all there is to show. */
const named = (all, id) => all.find((one) => one.id === id) ?? { id, name: id };

const token = ({ name }, remove) => make("span", "token", make("span", "", name),
  iconButton("close", `Take away ${name}`, remove));

/**
 * Any number of things, with a search box. `changed` gets their IDs. `more` can look for others.
 */
export function pickField({ picked, options, changed, more, label = "Add one", picture = "plus" }) {
  const ids = [...picked];
  const met = [];
  const tokens = make("div", "chips");
  const set = () => {
    changed([...ids]);
    draw();
  };
  const isNew = ({ id }) => !ids.includes(id);
  const find = finder(label, picture, () => options().filter(isNew), (one) => {
    met.push(one);
    ids.push(one.id);
    set();
  }, more && (async (words) => (await more(words)).filter(isNew)));
  const draw = () => {
    tokens.hidden = !ids.length;
    tokens.replaceChildren(...ids.map((id) => token(named([...met, ...options()], id), () => {
      ids.splice(ids.indexOf(id), 1);
      set();
    })));
    find.draw();
  };
  draw();
  return { place: make("div", "stack", find.place, tokens), draw };
}

const idsOf = (text) => (text ?? "").split(/[\s,;<@!>]+/).filter(Boolean);

/**
 * Who can reach someone. `who` is the setting with the choices, `roles` the other lists, and `me`
 * says the user's own ID. DMs can go by the same list, so it moves to whichever needs it: `lend`
 * takes a place for it, or null.
 */
export function peopleField({ asked, who, roles, answers, found, me, search }) {
  const list = make("div", "stack allowed");
  const parts = [
    ["Users", asked.id, idsOf(answers[asked.id]), (ids) => (answers[asked.id] = ids.join(", ")), search],
    ...roles.map(({ id, name }) => [name, id, answers[id] ?? [], (ids) => (answers[id] = ids)]),
  ].map(([name, id, picked, changed, more]) => ({
    name, isEmpty: () => !answers[id]?.length,
    ...pickField({ picked, changed, more, options: () => found[id] ?? [], label: more ? "Search by name, or paste an ID" : "Search", picture: "search" }),
  }));
  list.append(...parts.map(({ name, place }) => make("div", "field", make("span", "", name), place)),
    make("small", "", "Being in either list is enough."));
  const isEmpty = () => parts.every((part) => part.isEmpty());
  // Before there was a choice, having a list was the choice.
  if (!answers[who.id]) {
    const isMe = me() && idsOf(answers[asked.id]).join() === me() && roles.every(({ id }) => !answers[id]?.length);
    answers[who.id] = isMe ? "you" : isEmpty() ? who.choices[0].id : "list";
  }
  const mine = make("div");
  let lent = null;
  const draw = () => {
    const place = answers[who.id] === "list" ? mine : lent;
    if (place && list.parentElement !== place) place.append(list);
    if (!place) list.remove();
    mine.hidden = place !== mine;
  };
  const chips = make("div", "chips");
  const drawChips = () => chips.replaceChildren(...who.choices.map(({ id, name }, at) => {
    const chip = button("chip", () => {
      answers[who.id] = id;
      drawChips();
      draw();
      chips.children[at].focus();
    }, refer(name));
    chip.setAttribute("aria-pressed", answers[who.id] === id);
    return chip;
  }));
  drawChips();
  draw();
  const isUsed = () => list.isConnected;
  return {
    place: make("div", "stack", chips, mine),
    draw: () => parts.forEach((part) => part.draw()),
    lend(place) {
      lent = place;
      draw();
    },
    lacks: () => (isUsed() && isEmpty() ? "The allow list is empty. Add a user or a role." : ""),
    /** A list that nothing uses would still count. */
    tidy() {
      if (!isUsed()) for (const id of [asked.id, ...roles.map((one) => one.id)]) answers[id] = "";
    },
  };
}

/**
 * Where they listen. `servers`, if there are any, and `only` are the settings with the only ones
 * they have, and `others` are choices that get a row of their own. `lend` gets a place for the
 * allow list while one of those is set to it.
 */
export function channelsField({ asked, servers, only, others, answers, found, changed, lend }) {
  const heard = { mentions: "Mentions only", all: "Everything" };
  const whole = answers[asked.id] ?? [];
  // With everything heard everywhere, these are only heard for mentions.
  const except = whole.filter((id) => id.startsWith("-")).map((id) => id.slice(1));
  const kept = (answers[only.id] ?? []).filter((id) => id !== NOWHERE);
  const rows = [...new Set([...whole.filter((id) => !id.startsWith("-") && id !== EVERYWHERE), ...except, ...kept])].map((id) => ({ id, all: whole.includes(id) }));
  let some = answers[only.id]?.includes(NOWHERE) ? "none" : kept.length ? "list" : "all";
  let inSome = answers[servers?.id]?.length ? "list" : "all";
  let elsewhere = whole.includes(EVERYWHERE) ? "all" : "mentions";
  let picked = answers[servers?.id] ?? [];
  const known = () => found[asked.id] ?? [];
  const isIn = (one) => inSome === "all" || !one?.in || picked.includes(one.in);
  /** A channel in a server they don't have would do nothing. */
  const mine = () => rows.filter((row) => isIn(known().find((one) => one.id === row.id)));
  const save = () => {
    const all = some === "none" ? [] : mine();
    const whole = all.filter((row) => row.all).map((row) => row.id);
    if (servers) answers[servers.id] = inSome === "list" ? picked : [];
    answers[only.id] = some === "none" ? [NOWHERE] : some === "list" ? all.map((row) => row.id) : [];
    answers[asked.id] = some === "all" && elsewhere === "all" ? [EVERYWHERE, ...whole, ...all.filter((row) => !row.all).map((row) => `-${row.id}`)] : whole;
    changed();
  };
  const set = () => {
    save();
    draw();
  };
  /** A question with its choices beside it, and what they open below. */
  const part = (name, names, value, act, ...inside) => make("div", "part", make("div", "place", make("b", "", refer(name)), either(name, names, value, act)), ...inside);
  const serversIn = pickField({ picked, options: () => found[servers?.id] ?? [], label: "Add a server", changed(ids) {
    picked = ids;
    set();
  } });
  const find = finder("", "plus", () => known().filter((one) => isIn(one) && !rows.some((row) => row.id === one.id)), ({ id }) => {
    // With all of them on, adding one is for making it different.
    rows.push({ id, all: some === "all" && elsewhere !== "all" });
    set();
  });
  const list = make("div", "channels");
  const under = make("div", "inside-part", list, find.place);
  const drawList = () => {
    under.hidden = some === "none";
    const search = find.place.querySelector("input");
    search.placeholder = some === "all" ? "Set one channel differently" : "Add a channel";
    search.setAttribute("aria-label", search.placeholder);
    list.replaceChildren(
      ...(some === "all" ? [make("div", "place", make("span", "", mine().length ? "All others" : "In all of them"), either("In all of them", heard, elsewhere, (now) => {
        elsewhere = now;
        save();
      }))] : []),
      ...mine().map((row) => {
        const one = named(known(), row.id);
        return make("div", "place removable", make("span", "", one.name, ...(one.group ? [make("small", "", one.group)] : [])), either(one.name, heard, row.all ? "all" : "mentions", (now) => {
          row.all = now === "all";
          save();
        }), iconButton("close", `Take away ${one.name}`, () => {
          rows.splice(rows.indexOf(row), 1);
          set();
        }));
      }));
  };
  const inServers = make("div", "inside-part", serversIn.place);
  const draw = () => {
    inServers.hidden = inSome === "all";
    drawList();
    find.draw();
  };
  const place = make("div", "places",
    ...(servers ? [part(servers.name, { all: "All", list: "Allow list" }, inSome, (now) => {
      inSome = now;
      set();
    }, inServers)] : []),
    part(only.name, { all: "All", list: "Allow list", none: "None" }, some, (now) => {
      some = now;
      set();
    }, under),
    ...others.map((other) => {
      const lists = make("div", "inside-part");
      const look = () => lend?.(answers[other.id] === "list" ? lists : null);
      look();
      return part(other.name, Object.fromEntries(other.choices.map(({ id, name }) => [id, name])), answers[other.id] ?? other.choices[0].id, (now) => {
        answers[other.id] = now;
        look();
        changed();
      }, lists);
    }));
  draw();
  return {
    place,
    draw() {
      serversIn.draw();
      draw();
    },
    lacks: () => (inSome === "list" && !picked.length ? "The server list is empty. Add one, or choose All."
      : some === "list" && !mine().length ? "The channel list is empty. Add one, or choose All or None." : ""),
  };
}
