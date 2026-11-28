"use strict";
window.ChatAssets = (() => {
  const get = (id) => document.getElementById(id),
    dialog = get("asset-dialog"),
    note = get("asset-feedback");
  let catalog = [],
    next = [],
    custom = new Map(),
    reaction,
    loading = false,
    dirty = false,
    generation = 0;
  const files = new Map();
  const stickerMimes = { png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", webp: "image/webp", gif: "image/gif" };
  function fetchAssets(after) {
    const session = generation;
    rpc({ type: "list_assets", after }).catch((error) => {
      if (session !== generation) return;
      loading = false;
      next = [];
      status(String(error));
      if (dirty) {
        dirty = false;
        refresh();
      }
    });
  }
  function refresh() {
    if (loading) {
      dirty = true;
      return;
    }
    loading = true;
    next = [];
    fetchAssets(0);
  }
  function receive(e) {
    if (e.type === "assets_changed") {
      files.clear();
      refresh();
      return true;
    }
    if (e.type !== "assets") return false;
    next.push(...e.assets.map(([id, kind, name, owner, mime]) => ({ id, kind, name, owner, mime })));
    if (e.assets.length === 100) fetchAssets(next.at(-1).id);
    else {
      catalog = next;
      custom = new Map(catalog.filter((a) => a.kind === "emoji").map((a) => [":" + a.name + ":", a]));
      loading = false;
      if (dialog.open) render();
      if (rooms.get(selected)?.loaded) historyView.invalidate();
      if (dirty) {
        dirty = false;
        refresh();
      }
    }
    return true;
  }
  async function fetchBlob(asset, session) {
    const chunks = [];
    let offset = 0,
      total;
    do {
      if (session !== generation) throw Error("La sesión terminó.");
      const id = crypto.randomUUID();
      const e = asset.message
        ? await ChatTools.request(
            { type: "download", room: asset.room, message: asset.message, position: 0, offset },
            "file:" + asset.message + ":0",
          )
        : await ChatTools.request({ type: "asset_data", id: asset.id, offset, request_id: id }, id);
      const bytes = Uint8Array.from(atob(e.chunk), (c) => c.charCodeAt(0));
      if (
        e.offset !== offset ||
        !bytes.length ||
        e.size > 2 * 1024 * 1024 ||
        (total !== undefined && total !== e.size)
      )
        throw Error("Imagen incompleta.");
      total = e.size;
      chunks.push(bytes);
      offset += bytes.length;
    } while (offset < total);
    return new Blob(chunks, { type: asset.mime });
  }
  function blob(asset) {
    if (!files.has(asset.id)) {
      const pending = fetchBlob(asset, generation);
      files.set(asset.id, pending);
      pending.catch(() => {
        if (files.get(asset.id) === pending) files.delete(asset.id);
      });
      if (files.size > 32) files.delete(files.keys().next().value);
    }
    return files.get(asset.id);
  }
  const pendingImages = new WeakMap();
  const activeUrls = new WeakMap();
  const liveUrls = new Set();
  function revokeUrl(url) {
    if (liveUrls.delete(url)) URL.revokeObjectURL(url);
  }
  function detachImage(img) {
    observer.unobserve(img);
    const url = activeUrls.get(img);
    if (url) {
      activeUrls.delete(img);
      revokeUrl(url);
    }
  }
  const observer = new IntersectionObserver((entries) => {
    for (const { target, isIntersecting } of entries)
      if (isIntersecting) {
        observer.unobserve(target);
        const asset = pendingImages.get(target),
          session = generation;
        blob(asset)
          .then((data) => {
            if (!target.isConnected || session !== generation) return;
            const url = URL.createObjectURL(data);
            liveUrls.add(url);
            activeUrls.set(target, url);
            const cleanup = () => {
              if (activeUrls.get(target) === url) activeUrls.delete(target);
              revokeUrl(url);
            };
            target.onload = target.onerror = cleanup;
            target.src = url;
          })
          .catch(() => {
            target.alt = ":" + asset.name + ":";
          });
      }
  });
  const detachObserver = new MutationObserver((records) => {
    for (const record of records)
      for (const node of record.removedNodes) {
        if (node.nodeType !== 1 || node.isConnected) continue;
        if (node.matches("img.custom-emoji,img.chat-sticker")) detachImage(node);
        for (const img of node.querySelectorAll("img.custom-emoji,img.chat-sticker"))
          detachImage(img);
      }
  });
  for (const id of ["messages", "results", "asset-items", "draft-preview"]) {
    const root = get(id);
    if (root) detachObserver.observe(root, { subtree: true, childList: true });
  }
  function picture(asset) {
    const img = new Image();
    img.className = asset.message ? "chat-sticker" : "custom-emoji";
    img.alt = asset.message ? "Sticker " + asset.name : ":" + asset.name + ":";
    pendingImages.set(img, asset);
    observer.observe(img);
    return img;
  }
  const emoji = (token) => (custom.has(token) ? picture(custom.get(token)) : undefined);
  async function use(asset) {
    if (reaction) {
      reaction(":" + asset.name + ":");
      dialog.close();
      return;
    }
    if (asset.kind === "emoji") {
      const draft = get("draft"),
        token = ":" + asset.name + ":";
      if (
        draft.value.length + token.length - (draft.selectionEnd - draft.selectionStart) >
        draft.maxLength
      )
        return;
      draft.setRangeText(token, draft.selectionStart, draft.selectionEnd, "end");
      draft.dispatchEvent(new Event("input", { bubbles: true }));
      dialog.close();
      draft.focus();
      return;
    }
    ChatTools.attachSticker(asset);
    dialog.close();
    get("draft").focus();
  }
  function render() {
    const list = get("asset-items");
    list.replaceChildren();
    const query = get("asset-filter").value.toLowerCase().trim();
    for (const asset of catalog.filter(
      (a) => (!reaction || a.kind === "emoji") && a.name.includes(query),
    )) {
      const row = document.createElement("div"),
        b = document.createElement("button");
      b.type = "button";
      b.append(picture(asset), asset.name);
      b.title = asset.kind === "emoji" ? "Insertar emoji" : "Adjuntar sticker";
      b.onclick = () => use(asset).catch((e) => (note.textContent = e.message));
      if (asset.kind === "sticker" && !ChatRoles.roomHas(rooms.get(selected), ChatRoles.P.USE_STICKERS)) {
        b.disabled = true;
        b.title = "No tenés permiso para enviar stickers en este canal";
      }
      row.append(b);
      if (!reaction && (asset.owner === account || ChatRoles.has(ChatRoles.P.MODERATE_MESSAGES))) {
        const remove = document.createElement("button");
        remove.type = "button";
        remove.textContent = "×";
        remove.title = "Eliminar " + asset.name;
        remove.onclick = async () => {
          if (!confirm("¿Eliminar " + asset.name + " del servidor?")) return;
          const request_id = crypto.randomUUID();
          try {
            await ChatTools.request({ type: "delete_asset", id: asset.id, request_id }, request_id);
          } catch (e) {
            note.textContent = e.message;
          }
        };
        row.append(remove);
      }
      list.append(row);
    }
    if (!list.children.length) list.textContent = query ? "Sin resultados." : "Todavía no hay imágenes.";
  }
  function pick(fn) {
    reaction = fn;
    get("asset-manage").hidden = !!fn || !ChatRoles.has(ChatRoles.P.ADD_ASSETS);
    get("asset-filter").value = "";
    note.textContent = "";
    render();
    dialog.showModal();
  }
  get("open-assets").onclick = () => pick();
  get("assets-close").onclick = () => dialog.close();
  get("asset-filter").oninput = render;
  get("asset-form").onsubmit = async (e) => {
    e.preventDefault();
    if (selected == null) {
      note.textContent = "Abrí un canal de texto para subir una imagen.";
      return;
    }
    const file = get("asset-file").files[0],
      kind = get("asset-kind").value;
    if (!file || file.size > (kind === "emoji" ? 256 * 1024 : 2 * 1024 * 1024)) {
      note.textContent =
        kind === "emoji" ? "El máximo por emoji es 256 KiB." : "El máximo por sticker es 2 MiB.";
      return;
    }
    const btn = e.target.querySelector("button");
    btn.disabled = true;
    try {
      await ChatTools.saveAsset(selected, file, kind, get("asset-name").value);
      get("asset-form").reset();
      note.textContent = "Imagen guardada.";
    } catch (err) {
      note.textContent = err.message;
    } finally {
      btn.disabled = false;
    }
  };
  function disconnect() {
    generation++;
    observer.disconnect();
    for (const url of liveUrls) URL.revokeObjectURL(url);
    liveUrls.clear();
    files.clear();
    custom.clear();
    catalog = [];
    next = [];
    dirty = loading = false;
    if (dialog.open) dialog.close();
  }
  return {
    sticker(m) {
      const ext = (m.filename || "").split(".").at(-1)?.toLowerCase();
      return picture({
        id: m.sticker,
        name: m.filename,
        mime: stickerMimes[ext] || "image/png",
        room: m.room,
        message: m.id,
      });
    },
    names(prefix) {
      return [...custom.keys()].filter((k) => k.slice(1).startsWith(prefix.toLowerCase())).slice(0, 10);
    },
    connect() {
      disconnect();
      refresh();
    },
    disconnect,
    receive,
    pick,
    emoji,
    hasEmoji: () => custom.size > 0,
  };
})();
