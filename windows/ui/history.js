// Keep a measured window of DOM rows while the room retains its paged message data.
function messageHistory(box, list, createRow, group) {
  const top = document.getElementById("history-top"),
    bottom = document.getElementById("history-bottom");
  const heights = new WeakMap();
  let room,
    items = [],
    offsets = [0],
    start = 0,
    frame;
  const estimate = 42;
  function rebuild(from = 0) {
    for (let i = from; i < items.length; i++)
      offsets[i + 1] = offsets[i] + (heights.get(items[i]) || estimate);
    offsets.length = items.length + 1;
  }
  function locate(pixel) {
    let lo = 0,
      hi = items.length;
    while (lo < hi) {
      const mid = Math.floor((lo + hi) / 2);
      if (offsets[mid + 1] <= pixel) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  }
  const measure = new ResizeObserver((entries) => {
    if (!box.clientHeight) return;
    const before = offsets[start] || 0;
    const follow = box.scrollHeight - box.scrollTop - box.clientHeight < 5;
    let from = items.length;
    for (const { target } of entries) {
      const i = Number(target.dataset.position);
      if (!target.isConnected || items[i] !== target.message) continue;
      const h = target.offsetHeight + (parseFloat(getComputedStyle(target).marginTop) || 0);
      if (h > 0 && heights.get(target.message) !== h) {
        heights.set(target.message, h);
        from = Math.min(from, i);
      }
    }
    if (from === items.length) return;
    rebuild(from);
    box.scrollTop += offsets[start] - before;
    if (follow) box.scrollTop = box.scrollHeight;
    schedule();
  });
  function schedule() {
    if (!frame)
      frame = requestAnimationFrame(() => {
        frame = undefined;
        draw();
      });
  }
  function draw() {
    if (!box.clientHeight) return;
    const y = Math.max(0, box.getBoundingClientRect().top - top.getBoundingClientRect().top);
    const large = items.length > 100;
    start = large ? Math.max(0, locate(y) - 12) : 0;
    const end = large ? Math.min(items.length, locate(y + box.clientHeight) + 14) : items.length;
    top.style.height = offsets[start] + "px";
    bottom.style.height = offsets.at(-1) - offsets[end] + "px";
    const wanted = new Map();
    for (let i = start; i < end; i++) wanted.set(items[i].id, items[i]);
    const kept = new Map();
    for (const li of [...list.children]) {
      const m = li.message;
      if (m && wanted.get(m.id) === m) kept.set(m.id, li);
      else {
        measure.unobserve(li);
        li.remove();
      }
    }
    let cursor = list.firstElementChild;
    for (let i = start; i < end; i++) {
      const m = items[i];
      let node = kept.get(m.id);
      if (!node) node = createRow(m);
      if (node !== cursor) list.insertBefore(node, cursor);
      node.dataset.position = i;
      measure.observe(node);
      cursor = node.nextElementSibling;
    }
    group();
  }
  box.addEventListener("scroll", schedule, { passive: true });
  new ResizeObserver(schedule).observe(box);
  function reset(r) {
    if (r !== room) {
      room = r;
      measure.disconnect();
      list.replaceChildren();
    }
    items = Array.from(r?.messages.values() || []).sort((a, b) => a.id - b.id);
    rebuild();
    draw();
  }
  function insert(r, m) {
    if (r !== room || (items.length && items.at(-1).id >= m.id)) {
      reset(r);
      return;
    }
    items.push(m);
    rebuild(items.length - 1);
    draw();
  }
  return {
    reset,
    insert,
    draw,
    replace(oldNode, newNode) {
      if (!oldNode) return;
      measure.unobserve(oldNode);
      if (newNode) {
        if (oldNode.dataset.position !== undefined) newNode.dataset.position = oldNode.dataset.position;
        oldNode.replaceWith(newNode);
        measure.observe(newNode);
      } else oldNode.remove();
    },
    invalidate() {
      const follow = box.scrollHeight - box.scrollTop - box.clientHeight < 5;
      for (const li of [...list.children]) {
        const m = li.message;
        if (m && (m.body.includes(":") || m.reactions?.includes(":"))) {
          measure.unobserve(li);
          li.replaceWith(createRow(m));
        }
      }
      draw();
      if (follow) box.scrollTop = box.scrollHeight;
    },
  };
}
