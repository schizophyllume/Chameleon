// Earlier chats, for reading again or going back to.
import { Chat } from "./chat.js";
import { icon } from "./icons.js";
import { button, invoke, make } from "./parts.js";
import { closePopUp, popUp } from "./popup.js";
import { refer } from "./say.js";

const day = new Intl.DateTimeFormat(undefined, { weekday: "short", day: "numeric", month: "short", year: "numeric" });
const time = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });

/** When a record began, which is its name. */
function began(name) {
  const [, date, hour, minute] = name.match(/^(\d{4}-\d\d-\d\d)T(\d\d)-(\d\d)/) ?? [];
  const when = new Date(`${date}T${hour}:${minute}`);
  return isNaN(when) ? [name, ""] : [day.format(when), time.format(when)];
}

/** `pickUp` gets the name of one to go back to. */
export async function pastChats(agent, problem, pickUp) {
  const chats = await invoke("past_chats", { agent: agent.id }).catch(problem);
  if (!chats) return;
  const read = async ({ name, can_pick_up }) => {
    const lines = await invoke("past_chat", { agent: agent.id, name }).catch(problem);
    if (!lines) return;
    const chat = new Chat(agent, { problem });
    chat.fill(lines);
    popUp(began(name).filter(Boolean).join(", "), list, chat.log,
      ...(can_pick_up ? [button("main", async () => (await pickUp(name)) && closePopUp(), "Carry on with this chat")] : []));
  };
  const days = Map.groupBy(chats, ({ name }) => began(name)[0]);
  const list = () => popUp("Past chats", null,
    ...(agent.transcripts ? [] : [make("p", "quiet", refer("They don't keep a record, so new chats aren't here. Full record is under Manage, Memory."))]),
    ...(chats.length || !agent.transcripts ? [] : [make("p", "quiet", "None yet.")]),
    ...[...days].flatMap(([when, some]) => [make("h3", "", when), make("div", "rows", ...some.map((chat) =>
      button("row", () => read(chat), icon("chat"), make("span", "", make("b", "", chat.first), make("small", "", began(chat.name)[1])))))]));
  list();
}
