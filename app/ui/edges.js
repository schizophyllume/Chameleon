// The edges beside the chat, which can be dragged to make the panels wider or narrower.
const home = document.getElementById("home");
const side = document.getElementById("side");
/** What the chat always keeps. */
const CHAT = 380;
const PANELS = {
  nav: { usual: 224, least: 160, most: 420, toRight: 1 },
  side: { usual: 292, least: 240, most: 700, toRight: -1 },
};
const saved = (name) => Number(localStorage.getItem(`${name}-width`)) || PANELS[name].usual;
/** How wide each is now, which is less than what's saved if the window's too small for it. */
const now = {};

function fit(name, width) {
  const { least, most } = PANELS[name];
  const other = name === "nav" ? (side.hidden ? 0 : now.side ?? saved("side")) : now.nav ?? saved("nav");
  now[name] = Math.round(Math.max(least, Math.min(width, most, innerWidth - other - CHAT)));
  home.style.setProperty(`--${name}`, `${now[name]}px`);
  const edge = home.querySelector(`[data-edge="${name}"]`);
  edge.setAttribute("aria-valuenow", now[name]);
  edge.setAttribute("aria-valuemin", least);
  edge.setAttribute("aria-valuemax", most);
}

export function fitPanels() {
  for (const name of Object.keys(PANELS)) fit(name, saved(name));
}

for (const edge of home.querySelectorAll("[data-edge]")) {
  const name = edge.dataset.edge;
  const { usual, toRight } = PANELS[name];
  const keep = () => localStorage.setItem(`${name}-width`, now[name]);
  edge.addEventListener("pointerdown", (event) => {
    if (event.button) return;
    // Otherwise it selects the text it passes.
    event.preventDefault();
    edge.focus({ focusVisible: false });
    edge.setPointerCapture(event.pointerId);
    const [from, width] = [event.clientX, now[name]];
    const move = ({ clientX }) => fit(name, width + (clientX - from) * toRight);
    edge.addEventListener("pointermove", move);
    edge.addEventListener("lostpointercapture", () => {
      edge.removeEventListener("pointermove", move);
      if (now[name] !== width) keep();
    }, { once: true });
  });
  edge.addEventListener("dblclick", () => {
    fit(name, usual);
    localStorage.removeItem(`${name}-width`);
  });
  edge.addEventListener("keydown", ({ key }) => {
    const by = { ArrowLeft: -16, ArrowRight: 16 }[key];
    if (!by) return;
    fit(name, now[name] + by * toRight);
    keep();
  });
}
addEventListener("resize", fitPanels);
fitPanels();
