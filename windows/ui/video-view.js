export function videoViewport(video) {
  const viewport = document.createElement("div"),
    plane = document.createElement("div");
  viewport.className = "video-viewport";
  plane.className = "video-plane";
  viewport.tabIndex = 0;
  viewport.setAttribute("aria-label", "Video. Usá + y − para ampliar y las flechas para mover.");
  viewport.append(plane);
  plane.append(video);
  let scale = 1,
    x = 0,
    y = 0,
    dragged = false;
  const pointers = new Map();
  function apply() {
    const dx = ((scale - 1) * viewport.clientWidth) / 2,
      dy = ((scale - 1) * viewport.clientHeight) / 2;
    x = Math.max(-dx, Math.min(dx, x));
    y = Math.max(-dy, Math.min(dy, y));
    plane.style.transform = scale === 1 ? "" : `translate(${x}px,${y}px) scale(${scale})`;
    viewport.classList.toggle("zoomed", scale > 1);
  }
  new ResizeObserver(() => {
    if (scale > 1) apply();
  }).observe(viewport);
  function zoom(value, px = 0, py = 0) {
    const next = Math.max(1, Math.min(8, value));
    x = px - ((px - x) * next) / scale;
    y = py - ((py - y) * next) / scale;
    scale = next;
    apply();
  }
  const distance = (a, b) => Math.hypot(a.x - b.x, a.y - b.y);
  function relative(e) {
    const r = viewport.getBoundingClientRect();
    return { x: e.clientX - r.x - r.width / 2, y: e.clientY - r.y - r.height / 2 };
  }
  viewport.addEventListener(
    "wheel",
    (e) => {
      if (e.target.closest(".drawing")) return;
      e.preventDefault();
      const p = relative(e);
      zoom(scale * (e.deltaY < 0 ? 1.25 : 0.8), p.x, p.y);
    },
    { passive: false },
  );
  viewport.onpointerdown = (e) => {
    if (e.target.closest(".drawing") || e.button !== 0) return;
    if (!pointers.size) dragged = false;
    pointers.set(e.pointerId, relative(e));
    if (scale > 1 || pointers.size > 1) {
      for (const id of pointers.keys()) {
        if (!viewport.hasPointerCapture(id)) {
          try { viewport.setPointerCapture(id); } catch {}
        }
      }
    }
  };
  viewport.onpointermove = (e) => {
    const old = pointers.get(e.pointerId);
    if (!old) return;
    const p = relative(e),
      other = [...pointers.entries()].find(([id]) => id !== e.pointerId)?.[1];
    if (other) {
      zoom(
        (scale * distance(p, other)) / Math.max(1, distance(old, other)),
        (p.x + other.x) / 2,
        (p.y + other.y) / 2,
      );
      dragged = true;
    } else if (scale > 1) {
      x += p.x - old.x;
      y += p.y - old.y;
      apply();
      if (distance(old, p) > 1) dragged = true;
    }
    pointers.set(e.pointerId, p);
  };
  viewport.onpointerup =
    viewport.onpointercancel =
    viewport.onlostpointercapture =
      (e) => pointers.delete(e.pointerId);
  viewport.onpointerleave = (e) => {
    if (!viewport.hasPointerCapture(e.pointerId)) pointers.delete(e.pointerId);
  };
  viewport.addEventListener(
    "click",
    (e) => {
      if (dragged) {
        e.stopPropagation();
        dragged = false;
      }
    },
    true,
  );
  viewport.onkeydown = (e) => {
    if (e.key === "+" || e.key === "=") zoom(scale * 1.25);
    else if (e.key === "-") zoom(scale / 1.25);
    else if (e.key === "0") zoom(1);
    else if (scale > 1 && ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(e.key)) {
      x += e.key === "ArrowLeft" ? 32 : e.key === "ArrowRight" ? -32 : 0;
      y += e.key === "ArrowUp" ? 32 : e.key === "ArrowDown" ? -32 : 0;
      apply();
    } else return;
    e.preventDefault();
    e.stopPropagation();
  };
  return viewport;
}
