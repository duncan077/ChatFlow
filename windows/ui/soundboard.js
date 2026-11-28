const el = id => document.getElementById(id);
const rate = 16000;
const icons = ["🎵","👏","😂","🎉","🥁","🔔","❤️","✨","📣","🐱","🎸","🚀"];
for (const icon of icons) el("sound-icon").add(new Option(icon, icon));

function badge(icon) {
  if (icon.startsWith("data:image/png;base64,")) {
    const img = new Image();
    img.src = icon; img.alt = "";
    return img;
  }
  const span = document.createElement("span");
  span.textContent = icon;
  return span;
}

async function encodeClip(file) {
  if (!file || file.size > 12 * 1024 * 1024) throw Error("Elegí un archivo de audio de hasta 12 MB.");
  const decoder = new OfflineAudioContext(1, 1, rate);
  const buffer = await decoder.decodeAudioData(await file.arrayBuffer());
  if (!buffer.length || buffer.duration > 6) throw Error("El audio debe durar hasta 6 segundos.");
  const frames = Math.max(1, Math.ceil(buffer.duration * rate));
  const mixer = new OfflineAudioContext(1, frames, rate);
  const source = mixer.createBufferSource();
  source.buffer = buffer; source.connect(mixer.destination); source.start();
  const samples = (await mixer.startRendering()).getChannelData(0);
  const bytes = new Uint8Array(samples.length * 2), view = new DataView(bytes.buffer);
  samples.forEach((sample, i) => view.setInt16(i * 2, Math.round(Math.max(-1, Math.min(1, sample)) * 32767), true));
  let binary = "";
  for (let i = 0; i < bytes.length; i += 8192) binary += String.fromCharCode(...bytes.subarray(i, i+8192));
  return btoa(binary);
}

async function customIcon(file) {
  if (!file) return el("sound-icon").value;
  if (file.size > 4 * 1024 * 1024) throw Error("Elegí una imagen de hasta 4 MB.");
  const image = await createImageBitmap(file);
  try {
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 32;
    const scale = 32 / Math.max(image.width, image.height);
    const w = image.width * scale, h = image.height * scale;
    canvas.getContext("2d").drawImage(image,(32-w)/2,(32-h)/2,w,h);
    return canvas.toDataURL("image/png");
  } finally {
    image.close();
  }
}

export function soundboard(call, request, report, isLocalMuted) {
  const panel = el("sound-panel"), list = el("sound-list"), feedback = el("sound-feedback");
  const context = new AudioContext();
  const clips = new Map(), active = new Set(), effects = new Set(), pending = new Set();
  let closed = false, listing = 0, before;
  const mutes = new Set();
  function unlock() {
    return context.state === "suspended" ? context.resume().catch(() => {}) : Promise.resolve();
  }
  unlock();
  const output = el("audiooutput");
  function setOutput() {
    if (context.setSinkId) context.setSinkId(output.value || "").catch(e => report(e.message));
  }
  setOutput();
  output.addEventListener("change", setOutput);
  async function load(more = false) {
    if (!call.id || !panel.open) return;
    const generation = ++listing;
    try {
      const rows = await request("sound_list", {before: more ? before : null});
      if (closed || generation !== listing) return;
      if (!more) list.replaceChildren();
      for (const [id, name, icon] of rows) {
        const button = document.createElement("button");
        button.type = "button"; button.dataset.id = id;
        const label = document.createElement("span");
        label.textContent = name; button.append(badge(icon), label);
        button.onclick = () => {
          unlock();
          request("play_sound", {id}).catch(e => {if (!closed) feedback.textContent = e.message;});
        };
        list.append(button);
      }
      before = rows.at(-1)?.[0];
      el("sound-more").hidden = rows.length < 24;
      if (!list.childElementCount) list.textContent = "Todavía no hay sonidos.";
    } catch (e) { if (!closed) feedback.textContent = e.message; }
  }
  panel.ontoggle = () => { if (panel.open) { unlock(); load(); } };
  el("sound-more").onclick = () => load(true);
  const form = el("sound-form");
  form.onsubmit = async e => {
    e.preventDefault();
    const button = form.querySelector("button");
    button.disabled = true; feedback.textContent = "Preparando el sonido…";
    try {
      const title = el("sound-name").value.trim();
      if (!title) throw Error("Ingresá un nombre para el sonido.");
      const [audio, icon] = await Promise.all([encodeClip(el("sound-file").files[0]),customIcon(el("sound-image").files[0])]);
      if (closed) return;
      await request("create_sound", {title, icon, audio});
      if (closed) return;
      form.reset(); el("sound-upload").open = false; feedback.textContent = "Sonido guardado.";
    } catch (e) { if (!closed) feedback.textContent = e.message; }
    finally { if (!closed) button.disabled = false; }
  };
  function clip(id) {
    let promise = clips.get(id);
    if (!promise) {
      promise = request("sound_data", {id}).then(data => {
        const raw = atob(data);
        const frames = Math.floor(raw.length / 2);
        if (!frames) throw Error("El sonido está vacío.");
        const audio = context.createBuffer(1, frames, rate);
        const samples = audio.getChannelData(0);
        for (let i = 0; i < samples.length; i++) {
          const word = raw.charCodeAt(2*i) | (raw.charCodeAt(2*i+1)<<8);
          samples[i] = ((word << 16) >> 16) / 32768;
        }
        return audio;
      });
      promise.catch(() => { if (clips.get(id) === promise) clips.delete(id); });
    }
    clips.delete(id); clips.set(id,promise);
    if (clips.size > 16) clips.delete(clips.keys().next().value);
    return promise;
  }
  function floatIcon(event) {
    const fx = {sender:event.sender, node:document.createElement("span")};
    function remove() { clearTimeout(fx.timer); fx.node.remove(); effects.delete(fx); }
    fx.remove = remove;
    if (effects.size >= 6) effects.values().next().value.remove();
    fx.node.append(badge(event.icon));
    fx.node.setAttribute("aria-label",event.username+" · "+event.name);
    fx.node.title = fx.node.getAttribute("aria-label");
    const fullscreen = document.fullscreenElement;
    if (fullscreen && el("call-panel").contains(fullscreen)) {
      fx.node.classList.add("fullscreen-sound"); fullscreen.append(fx.node);
    } else el("sound-floats").append(fx.node);
    effects.add(fx);
    fx.timer = setTimeout(remove, 2700);
  }
  function playReady() {
    if (closed || context.state !== "running") return;
    for (const item of pending) {
      if (!item.buffer) continue;
      pending.delete(item);
      if (performance.now() - item.at > 15000) continue;
      if (active.size >= 4) active.values().next().value.stop();
      const player = context.createBufferSource();
      player.buffer = item.buffer; player.connect(context.destination);
      const entry = {
        sender: item.event.sender,
        stop: () => {
          try { player.stop(); } catch {}
          try { player.disconnect(); } catch {}
          active.delete(entry);
        },
      };
      active.add(entry);
      player.onended = () => {
        try { player.disconnect(); } catch {}
        active.delete(entry);
      };
      player.start(); floatIcon(item.event);
    }
  }
  context.onstatechange = playReady;
  async function play(event) {
    if (closed || mutes.has(event.sender) || isLocalMuted(event.sender)) return;
    const item = {event, at:performance.now()};
    if (pending.size >= 4) pending.delete(pending.values().next().value);
    pending.add(item);
    try {
      item.buffer = await clip(event.id);
      if (!pending.has(item)) return;
      if (context.state === "running") playReady();
      else el("play-media").hidden = false;
    } catch (e) { pending.delete(item); if (!closed) report(e.message); }
  }
  function stopSender(sender) {
    for (const item of pending) if (item.event.sender === sender) pending.delete(item);
    for (const entry of active) if (entry.sender === sender) entry.stop();
    for (const fx of effects) if (fx.sender === sender) fx.remove();
  }
  return {
    play, load, unlock, mutes, setOutput, stopSender,
    setMuted(sender, muted) {
      if (muted) {
        mutes.add(sender);
        stopSender(sender);
      } else mutes.delete(sender);
    },
    close() {
      closed = true; pending.clear(); context.onstatechange = null; panel.open = false; panel.ontoggle = null;
      el("sound-more").onclick = null; form.onsubmit = null;
      for (const entry of active) entry.stop();
      for (const fx of effects) fx.remove();
      output.removeEventListener("change",setOutput);
      context.close().catch(() => {}); clips.clear(); form.reset(); list.replaceChildren();
      el("sound-upload").open = false; form.querySelector("button").disabled = false;
      feedback.textContent = ""; el("sound-more").hidden = true;
    },
  };
}
