// A box over everything.
import { iconButton, make } from "./parts.js";

const dialog = document.getElementById("pop-up");

/** Shows something in the box, in place of what was there. */
export function popUp(title, back, ...inside) {
  const heading = make("h2", "", title);
  heading.id = "pop-up-title";
  const body = make("div", "stack", ...inside);
  dialog.replaceChildren(
    make("div", "pop-top", ...(back ? [iconButton("back", "Back", back)] : []), heading, iconButton("close", "Close", closePopUp)), body);
  // So a stray click doesn't lose what's been filled in.
  dialog.onclick = (event) => {
    if (!body.querySelector("input") && event.target === dialog) closePopUp();
  };
  if (!dialog.open) dialog.showModal();
}

export const closePopUp = () => dialog.close();

// Escape is for this, not for the wizard behind it.
dialog.addEventListener("keydown", (event) => event.stopPropagation());
