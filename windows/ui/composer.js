import MarkdownIt from "markdown-it";

const md = new MarkdownIt({ html: false, breaks: true, linkify: true }).disable(["image", "table"]);
md.validateLink = (url) => {
  try {
    const parsed = new URL(url);
    return (parsed.protocol === "https:" || parsed.protocol === "http:") && Boolean(parsed.hostname);
  } catch {
    return false;
  }
};
const get = (id) => document.getElementById(id);
export function render(body, text) {
  // Keep the ordinary chat row inexpensive; authored HTML is always inert.
  if (/[*~_\x60<[:@#\n]|^\d+[.)] |^[-+>]|https?:\/\/|www\./i.test(text))
    body.innerHTML = md.render(text);
  else body.textContent = text;
  for (const link of body.querySelectorAll("a")) {
    link.target = "_blank";
    link.rel = "noopener noreferrer";
    link.title = link.hostname;
  }
  if (!text.includes("@") && !text.includes(":")) return;
  const walker = document.createTreeWalker(body, NodeFilter.SHOW_TEXT);
  const nodes = [];
  while (walker.nextNode())
    if (!walker.currentNode.parentElement.closest("a,code,pre")) nodes.push(walker.currentNode);
  for (const node of nodes) {
    const parts = node.data.split(/(@[\w-]+|:[a-z0-9_]{2,24}:)/g);
    if (parts.length === 1) continue;
    node.replaceWith(
      ...parts.map((part, i) => {
        if (i % 2 && part.startsWith("@")) {
          const tag = document.createElement("mark");
          tag.textContent = part;
          return tag;
        }
        return i % 2 ? window.ChatAssets?.emoji(part) || part : part;
      }),
    );
  }
}
const tools = [
  ["Negrita", "B", "**", "**"],
  ["Cursiva", "I", "*", "*"],
  ["Tachado", "S", "~~", "~~"],
  ["Código", "<>", "\x60", "\x60"],
  ["Bloque de código", "{ }", "\n\x60\x60\x60\n", "\n\x60\x60\x60\n"],
  ["Cita", "❯", "> "],
  ["Lista", "•", "- "],
  ["Enlace", "↗", "[", "](https://)"],
];
export function init() {
  const draft = get("draft"),
    bar = get("format-tools"),
    preview = get("draft-preview");
  let previewing = false;
  function insert(tool) {
    const [, , before, after] = tool;
    let start = draft.selectionStart,
      end = draft.selectionEnd;
    if (!after) start = draft.value.lastIndexOf("\n", start - 1) + 1;
    const selected = draft.value.slice(start, end);
    const content =
      after === undefined
        ? selected
            .split("\n")
            .map((line) => before + line)
            .join("\n")
        : before + (selected || "texto") + after;
    if (draft.value.length - end + start + content.length > draft.maxLength) return;
    draft.setRangeText(content, start, end, "end");
    draft.focus();
    if (after) draft.setSelectionRange(start + before.length, start + content.length - after.length);
    draft.dispatchEvent(new Event("input", { bubbles: true }));
  }
  for (const tool of tools) {
    const b = document.createElement("button");
    b.type = "button";
    b.title = tool[0];
    b.setAttribute("aria-label", tool[0]);
    b.textContent = tool[1];
    b.onclick = () => insert(tool);
    bar.append(b);
  }
  function showPreview(on) {
    previewing = on;
    preview.hidden = !on;
    draft.hidden = on;
    if (on) render(preview, draft.value);
    for (const b of bar.querySelectorAll("button")) b.disabled = on;
    get("preview-toggle").setAttribute("aria-pressed", String(on));
    get("preview-toggle").textContent = on ? "Editar" : "Vista previa";
  }
  get("preview-toggle").onclick = () => showPreview(!previewing);
  get("expand-draft").onclick = (e) => {
    const expanded = get("composer").classList.toggle("expanded");
    e.currentTarget.setAttribute("aria-pressed", String(expanded));
  };
  get("format-toggle").onclick = (e) => {
    const on = get("composer-tools").hidden;
    get("composer-tools").hidden = !on;
    e.currentTarget.setAttribute("aria-expanded", String(on));
    if (!on) showPreview(false);
  };
  draft.addEventListener("keydown", (e) => {
    if (!(e.ctrlKey || e.metaKey) || e.altKey || e.isComposing) return;
    const key = e.key.toLowerCase();
    const index = e.shiftKey ? (key === "x" ? 2 : undefined) : { b: 0, i: 1, e: 3, k: 7 }[key];
    if (index === undefined) return;
    e.preventDefault();
    e.stopPropagation();
    insert(tools[index]);
  });
  function attach(files) {
    if (!files?.length) return false;
    if (files.length > 10 || Array.from(files).some(file=>file.size > 50 * 1024 * 1024)) {
      status("Elegí hasta 10 archivos de hasta 50 MiB cada uno.");
      return true;
    }
    const transfer = new DataTransfer();
    for (const file of files) transfer.items.add(file);
    const input = get("attachment");
    input.files = transfer.files;
    input.dispatchEvent(new Event("change", { bubbles: true }));
    return true;
  }
  draft.addEventListener("paste", (e) => {
    if (attach(e.clipboardData?.files)) e.preventDefault();
  });
  const page = get("text-page");
  page.addEventListener("dragover", (e) => {
    if (e.dataTransfer.types.includes("Files")) e.preventDefault();
  });
  page.addEventListener("drop", (e) => {
    if (e.dataTransfer.types.includes("Files")) {
      e.preventDefault();
      attach(e.dataTransfer.files);
    }
  });
  return () => showPreview(false);
}
