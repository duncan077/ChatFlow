export function attachPen(figure, request, own, report, desktop) {
  const ns = "http://www.w3.org/2000/svg";
  const overlay = document.createElementNS(ns, "svg");
  overlay.setAttribute("viewBox", "0 0 1000 1000");
  overlay.setAttribute("preserveAspectRatio", "xMidYMid meet");
  const ink = document.createElementNS(ns, "g");
  const draft = document.createElementNS(ns, "g");
  overlay.append(ink, draft);
  const wrapper = document.createElement("div");
  wrapper.className = "screen-frame";
  const video = figure.querySelector("video");
  function fitVideo() {
    if (!video.videoWidth || !video.videoHeight) return;
    overlay.setAttribute("viewBox", "0 0 " + video.videoWidth + " " + video.videoHeight);
    const scale = "scale(" + video.videoWidth / 1000 + " " + video.videoHeight / 1000 + ")";
    ink.setAttribute("transform", scale);
    draft.setAttribute("transform", scale);
  }
  video.addEventListener("resize", fitVideo);
  fitVideo();
  video.replaceWith(wrapper);
  wrapper.append(video, overlay);
  const pen = document.createElement("button");
  pen.className = "link";
  pen.textContent = "Anotar";
  pen.setAttribute("aria-pressed", "false");
  figure.append(pen);
  let drawing = false,
    points = [],
    revision = -1,
    allowed = false,
    pinned = false,
    pending,
    required = -1;
  const tools = document.createElement("div");
  tools.className = "ink-options";
  tools.setAttribute("popover", "auto");
  tools.setAttribute("role","dialog");
  tools.setAttribute("aria-label","Anotaciones");
  figure.append(tools);
  const header = document.createElement("header"), title = document.createElement("strong");
  title.textContent = "Anotaciones";
  header.append(title);
  const fields = document.createElement("div"), actions = document.createElement("div");
  fields.className = "ink-fields"; actions.className = "ink-actions";
  const settings = document.createElement("details"), summary = document.createElement("summary");
  summary.textContent = "Opciones de la pantalla";
  settings.append(summary);
  tools.append(header,fields,actions);
  if (own || desktop) tools.append(settings);
  const button = (label, fn, parent=actions) => {
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = label;
    b.onclick = fn;
    parent.append(b);
    return b;
  };
  const select = (label, options) => {
    const field = document.createElement("label");
    field.textContent = label;
    const node = document.createElement("select");
    for (const [value, text] of options) node.add(new Option(text, value));
    field.append(node);
    fields.append(field);
    return node;
  };
  function mode(on) {
    drawing = allowed && on;
    if (!drawing) cancelStroke();
    overlay.classList.toggle("drawing", drawing);
    pen.setAttribute("aria-pressed", String(drawing));
    draw.textContent = drawing ? "Dejar de dibujar" : "Dibujar";
  }
  const control = (operation) =>
    request("annotation_control", { operation }).catch((e) => report(e.message));
  const permit = own && button("Permitir anotaciones", () => control(allowed ? "disable" : "allow"),tools);
  const pin = own && button("Fijar nuevos trazos", () => control(pinned ? "fade" : "pin"),settings);
  const tool = select("Herramienta", [
    ["pen", "Lápiz"],
    ["highlighter", "Resaltador"],
    ["arrow", "Flecha"],
    ["rect", "Rectángulo"],
    ["ellipse", "Óvalo"],
  ]);
  const palette = document.createElement("div");
  palette.className="ink-palette"; palette.setAttribute("role","group"); palette.setAttribute("aria-label","Color del trazo");
  fields.append(palette);
  let color="#ffd34f";
  for (const [value,label] of [
    ["#ffd34f", "Amarillo"],
    ["#f25454", "Rojo"],
    ["#53baff", "Azul"],
    ["#64d879", "Verde"],
    ["#f4f4f4", "Blanco"],
    ["#cc8bff", "Violeta"],
  ]) {
    const swatch=button(label,()=>{
      color=value;
      for(const item of palette.children) item.setAttribute("aria-pressed",String(item===swatch));
    },palette);
    swatch.style.setProperty("--swatch",value); swatch.title=label;
    swatch.setAttribute("aria-pressed",String(color===value));
  }
  const width = select("Grosor", [
    ["2", "Fino"],
    ["4", "Medio"],
    ["8", "Grueso"],
  ]);
  width.value = "4";
  button("Deshacer", () => control("undo"));
  button("Borrar mis trazos", () => control("clear_mine"));
  if (own) button("Limpiar pantalla", () => control("clear"));
  const draw = button("Dibujar", () => {
    mode(!drawing);
    tools.hidePopover();
  },tools);
  draw.className="primary ink-draw";
  const close=button("×", () => tools.hidePopover(),header);
  close.setAttribute("aria-label","Cerrar anotaciones"); close.title="Cerrar";
  function positionTools() {
    if(!tools.matches(":popover-open")) return;
    const anchor=pen.getBoundingClientRect();
    tools.style.left=Math.max(8,Math.min(innerWidth-tools.offsetWidth-8,anchor.right-tools.offsetWidth))+"px";
    tools.style.top=Math.max(8,Math.min(innerHeight-tools.offsetHeight-8,anchor.bottom+5))+"px";
  }
  const resizeTools = new ResizeObserver(positionTools);
  tools.ontoggle = () => {
    if(tools.matches(":popover-open")) resizeTools.observe(tools);
    else resizeTools.disconnect();
  };
  pen.onclick = () => { tools.showPopover(); positionTools(); };
  let onDesktop = false,
    lines = new WeakMap(),
    scheduled = false,
    closed = false;
  const timers = new Set();
  function clearTimers() {
    for (const timer of timers) clearTimeout(timer);
    timers.clear();
  }
  const mirror = () => {
    if (scheduled || !onDesktop || closed) return;
    scheduled = true;
    queueMicrotask(() => {
      scheduled = false;
      if (!onDesktop || closed) return;
      desktop(Array.from(ink.children, (n) => lines.get(n)).filter(Boolean)).catch((err) => {
        report(String(err));
        setDesktop(false);
      });
    });
  };
  function setDesktop(on) {
    onDesktop = on;
    mirrorButton.textContent = on ? "Ocultar trazos del escritorio" : "Mostrar trazos en mi escritorio";
    if (on) mirror();
    else desktop(null).catch(() => {});
  }
  const mirrorButton =
    desktop && button("Mostrar trazos en mi escritorio", () => setDesktop(!onDesktop),settings);
  function sync(data) {
    if (closed || !figure.isConnected || !data || data.revision < revision) return;
    if (data.strokes) {
      allowed = data.allowed;
      pinned = data.pinned;
      clearTimers();
      ink.replaceChildren();
      for (const s of data.strokes) paint(s, data.time);
      if (!allowed) mode(false);
      if (own) {
        permit.textContent = allowed ? "Desactivar anotaciones" : "Permitir anotaciones";
        pin.textContent = pinned ? "Usar trazos temporales" : "Fijar nuevos trazos";
      }
      pen.disabled = !own && !allowed;
      draw.disabled = !allowed;
    } else if (data.revision === revision + 1) paint(data.stroke, data.time);
    else if (data.revision > revision) {
      required = Math.max(required, data.revision);
      refresh();
      return;
    }
    revision = data.revision;
    mirror();
  }
  function refresh() {
    if (!pending)
      pending = request("annotation_state", {})
        .then((data) => {
          sync(data);
          pending = undefined;
          if (!closed && figure.isConnected && required > revision) refresh();
        })
        .catch((e) => {
          pending = undefined;
          if (!closed) report(e.message);
        });
  }
  pen.disabled = !own;
  refresh();
  function point(event) {
    const transform = ink.getScreenCTM();
    if (!transform) return null;
    try {
      const p = new DOMPoint(event.clientX, event.clientY).matrixTransform(transform.inverse());
      if (!Number.isFinite(p.x) || !Number.isFinite(p.y)) return null;
      return [p.x, p.y].map((v) => Math.min(1000, Math.max(0, Math.round(v))));
    } catch {
      return null;
    }
  }
  let pendingFrame, activePointer = null;
  const brush = () => ({ points, tool: tool.value, color, width: Number(width.value) });
  function cancelStroke() {
    activePointer = null;
    points = [];
    if (pendingFrame) {
      cancelAnimationFrame(pendingFrame);
      pendingFrame = undefined;
    }
    draft.replaceChildren();
  }
  function preview() {
    pendingFrame = undefined;
    draft.replaceChildren();
    if (points.length > 1) paint(brush(), 0, true);
  }
  overlay.onpointerdown = (e) => {
    if (!drawing || !e.isPrimary || e.button !== 0 || activePointer !== null) return;
    const p = point(e);
    if (!p) return;
    activePointer = e.pointerId;
    try { overlay.setPointerCapture(e.pointerId); } catch {}
    points = [p];
  };
  overlay.onpointermove = (e) => {
    if (activePointer !== e.pointerId || !points.length) return;
    const p = point(e);
    if (!p) return;
    if (points.length < 127) points.push(p);
    else {
      points = points.filter((_, i) => i % 2 === 0);
      points.push(p);
    }
    if (!pendingFrame) pendingFrame = requestAnimationFrame(preview);
  };
  overlay.onpointerup = (e) => {
    if (activePointer !== e.pointerId) return;
    const p = point(e);
    if (points.length) {
      if (p) points.push(p);
      request("annotate", brush()).catch((err) => report(err.message));
    }
    cancelStroke();
  };
  overlay.onpointercancel = (e) => {
    if (activePointer === e.pointerId) cancelStroke();
  };
  overlay.onlostpointercapture = (e) => {
    if (activePointer === e.pointerId) cancelStroke();
  };
  function paint(s, time, previewing = false) {
    if (!s || !Array.isArray(s.points) || !s.points.length) return;
    const pts = s.points.filter(
      (p) => Array.isArray(p) && p.length >= 2 && Number.isFinite(p[0]) && Number.isFinite(p[1]),
    );
    if (!pts.length) return;
    const strokeColor =
      typeof s.color === "string" && /^#[0-9a-f]{6}$/i.test(s.color) ? s.color : "#ffd34f";
    const strokeWidth = Number.isFinite(Number(s.width))
      ? Math.max(1, Math.min(32, Number(s.width)))
      : 4;
    const [start, end] = [pts[0], pts.at(-1)];
    const [x, y] = start,
      [ex, ey] = end;
    let node;
    if (s.tool === "rect" || s.tool === "ellipse") {
      node = document.createElementNS(ns, s.tool);
      const w = Math.abs(x - ex),
        h = Math.abs(y - ey);
      const attrs =
        s.tool === "rect"
          ? { x: Math.min(x, ex), y: Math.min(y, ey), width: w, height: h }
          : { cx: (x + ex) / 2, cy: (y + ey) / 2, rx: w / 2, ry: h / 2 };
      for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
    } else {
      node = document.createElementNS(ns, "polyline");
      let shape = pts;
      if (s.tool === "arrow") {
        const a = Math.atan2(ey - y, ex - x),
          length = Math.min(32, Math.hypot(ex - x, ey - y) / 2);
        const tip = (angle) => [ex - length * Math.cos(angle), ey - length * Math.sin(angle)];
        shape = [start, end, tip(a - 0.5), end, tip(a + 0.5)];
      }
      node.setAttribute("points", shape.map((p) => p.join(",")).join(" "));
    }
    node.setAttribute("fill", "none");
    node.style.stroke = strokeColor;
    node.style.strokeWidth = String(strokeWidth * (s.tool === "highlighter" ? 4 : 1));
    if (s.tool === "highlighter") node.setAttribute("opacity", ".45");
    if (previewing) {
      draft.append(node);
      return;
    }
    if (desktop) {
      let linePoints;
      if (s.tool === "ellipse") {
        linePoints = Array.from({ length: 49 }, (_, i) => [
          Math.round((x + ex) / 2 + (Math.abs(x - ex) / 2) * Math.cos((i * Math.PI) / 24)),
          Math.round((y + ey) / 2 + (Math.abs(y - ey) / 2) * Math.sin((i * Math.PI) / 24)),
        ]);
      } else if (s.tool === "rect") {
        linePoints = [
          [x, y],
          [ex, y],
          [ex, ey],
          [x, ey],
          [x, y],
        ];
      } else
        linePoints = node
          .getAttribute("points")
          .split(" ")
          .map((p) => p.split(",").map((v) => Math.max(0, Math.min(1000, Math.round(Number(v))))));
      const [r, g, b] = strokeColor
        .slice(1)
        .match(/../g)
        .map((v) => parseInt(v, 16));
      lines.set(node, [
        r | (g << 8) | (b << 16),
        strokeWidth * (s.tool === "highlighter" ? 4 : 1),
        linePoints,
      ]);
    }
    ink.append(node);
    if (ink.childElementCount > 80) ink.firstChild.remove();
    if (s.expires) {
      const timer = setTimeout(
        () => {
          timers.delete(timer);
          if (closed) return;
          node.remove();
          mirror();
        },
        Math.max(0, s.expires - time),
      );
      timers.add(timer);
    }
  }
  sync.close = () => {
    closed = true;
    resizeTools.disconnect();
    clearTimers();
    cancelStroke();
    video.removeEventListener("resize", fitVideo);
    if (onDesktop) setDesktop(false);
  };
  return sync;
}
