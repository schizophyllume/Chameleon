// Turns an agent's text into elements. Never uses innerHTML, so nothing they write can run.
import { icon } from "./icons.js";
import { iconButton, make } from "./parts.js";

const element = (tag, ...children) => make(tag, "", ...children);

/** Inline `code`, **bold** and *italic*. */
function inline(text) {
  const parts = [];
  let from = 0;
  for (const match of text.matchAll(/`([^`\n]+)`|\*\*([^*\n]+)\*\*|\*([^*\s][^*\n]*)\*/g)) {
    parts.push(text.slice(from, match.index));
    if (match[1]) parts.push(element("code", match[1]));
    else if (match[2]) parts.push(element("strong", match[2]));
    else parts.push(element("em", match[3]));
    from = match.index + match[0].length;
  }
  return [...parts, text.slice(from)];
}

function prose(text) {
  return text.split(/\n{2,}/).filter((block) => block.trim()).flatMap((block) => {
    const lines = block.replace(/^\n+|\s+$/g, "").split("\n");
    const made = [];
    for (const line of lines) {
      const heading = line.match(/^#{1,6}\s+(.*)/);
      const item = line.match(/^\s*(?:[-*]|(\d+)[.)])\s+(.*)/);
      const last = made.at(-1);
      if (heading) made.push(element("h2", ...inline(heading[1])));
      else if (item) {
        const tag = item[1] ? "OL" : "UL";
        const list = last?.tagName === tag ? last : element(tag);
        if (list !== last) {
          if (item[1]) list.start = Number(item[1]);
          made.push(list);
        }
        list.append(element("li", ...inline(item[2])));
      } else if (last?.tagName === "P") last.append("\n", ...inline(line));
      else made.push(element("p", ...inline(line)));
    }
    return made;
  });
}

function code(text) {
  const copy = iconButton("copy", "Copy", async () => {
    await navigator.clipboard.writeText(text);
    copy.replaceChildren(icon("check"));
    setTimeout(() => copy.replaceChildren(icon("copy")), 1500);
  });
  return make("div", "code", element("pre", element("code", text)), copy);
}

export function markdown(text) {
  // Odd pieces are code. The last one can still be on its way.
  return text.split(/^```[^\n]*\n?/m).flatMap((piece, at) =>
    at % 2 ? [code(piece.replace(/\n$/, ""))] : prose(piece));
}
