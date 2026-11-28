import { createVoiceDirectory } from "./voice-directory.js";
import { Streams, streamKey } from "./streams.js";
import { videoViewport } from "./video-view.js";
import { Device } from "mediasoup-client";
import { processVoice, systemAudio } from "./audio.js";
import { captureDesktop } from "./desktop.js";
import { watchScreen } from "./screen-health.js";
import { nativeScreen } from "./native-screen.js";
import { attachPen } from "./annotations.js";
import { soundboard } from "./soundboard.js";

const element = (id) => document.getElementById(id);
const labels = {
  microphone: "Micrófono",
  camera: "Cámara",
  screen: "Pantalla",
  screen_audio: "Audio de pantalla",
};
let current;
let online = false;
let sequence = 0;
let invitation, signal, report, listVoiceRooms = () => [], selectVoiceRoom;
let reconnectRoom;
let ring,incomingNotice;

const panel = element("call-panel");
const grip = element("call-grip");
const conversation = element("conversation");
let drag;
function icon(name) {
  const ns = "http://www.w3.org/2000/svg", svg = document.createElementNS(ns, "svg"), use = document.createElementNS(ns, "use");
  svg.setAttribute("class", "icon");
  svg.setAttribute("aria-hidden", "true");
  use.setAttribute("href", "#i-" + name);
  svg.append(use);
  return svg;
}
// One attribute drives the three call layouts: the full room, the strip above other pages and the floating panel.
function syncMode() {
  panel.dataset.mode = panel.classList.contains("is-floating") ? "float"
    : conversation.dataset.page === "voice" && conversation.classList.contains("in-this-room") ? "room" : "strip";
}
new MutationObserver(syncMode).observe(conversation, {attributes:true, attributeFilter:["class","data-page"]});
syncMode();
function movePanel(x, y) {
  const bounds = panel.getBoundingClientRect();
  const edge = 8;
  panel.style.left = Math.max(edge, Math.min(x, document.documentElement.clientWidth - bounds.width - edge)) + "px";
  panel.style.top = Math.max(edge, Math.min(y, document.documentElement.clientHeight - bounds.height - edge)) + "px";
}
function fitPanel() {
  if (panel.classList.contains("is-floating") && panel.style.left) {
    const {left, top} = panel.getBoundingClientRect();
    movePanel(left, top);
  }
}
const panelObserver = new ResizeObserver(fitPanel);
window.addEventListener("resize", fitPanel);
function floatPanel(enabled) {
  panel.classList.toggle("is-floating", enabled);
  const floater = element("call-window"), floatLabel = enabled ? "Acoplar a la sala" : "Flotar en la app";
  floater.setAttribute("aria-pressed", String(enabled));
  floater.setAttribute("aria-label", floatLabel);
  floater.title = floatLabel;
  syncMode();
  grip.hidden = !enabled;
  element("call-people").open = !enabled;
  if (enabled) panelObserver.observe(panel);
  else {
    drag = undefined;
    panelObserver.disconnect();
    panel.style.removeProperty("left");
    panel.style.removeProperty("top");
  }
}
element("call-window").onclick = () => {
  const enabled = !panel.classList.contains("is-floating");
  floatPanel(enabled);
  if (enabled) panel.dispatchEvent(new Event("callfloat"));
  else if (typeof current?.room === "number") selectVoiceRoom(current.room);
};
grip.onpointerdown = e => {
  if (!e.isPrimary || e.button !== 0) return;
  const {left, top} = panel.getBoundingClientRect();
  drag = {id:e.pointerId, offsetX:e.clientX-left, offsetY:e.clientY-top};
  grip.setPointerCapture(e.pointerId);
};
grip.onpointermove = e => {
  if (drag?.id === e.pointerId) movePanel(e.clientX-drag.offsetX, e.clientY-drag.offsetY);
};
grip.onlostpointercapture = () => { drag = undefined; };
grip.onkeydown = e => {
  const step = e.shiftKey ? 40 : 12;
  const offset = {ArrowLeft:[-step,0],ArrowRight:[step,0],ArrowUp:[0,-step],ArrowDown:[0,step]}[e.key];
  if (!offset) return;
  e.preventDefault();
  const {left,top} = panel.getBoundingClientRect();
  movePanel(left+offset[0],top+offset[1]);
};

function stopRinging() {
  incomingNotice?.close();incomingNotice=undefined;
  if (!ring) return;
  clearInterval(ring.timer);
  ring.audio.close().catch(() => {});
  ring = undefined;
}

function startRinging() {
  stopRinging();
  const audio = new AudioContext();
  const chime = () => {
    if (audio.state !== "running") return;
    for (const [delay, hz] of [
      [0, 440],
      [0.18, 554],
    ]) {
      const oscillator = audio.createOscillator(),
        gain = audio.createGain();
      const t = audio.currentTime + delay;
      oscillator.frequency.value = hz;
      gain.gain.setValueAtTime(0, t);
      gain.gain.linearRampToValueAtTime(0.06, t + 0.015);
      gain.gain.linearRampToValueAtTime(0, t + 0.16);
      oscillator.connect(gain).connect(audio.destination);
      oscillator.onended = () => {
        oscillator.disconnect();
        gain.disconnect();
      };
      oscillator.start(t);
      oscillator.stop(t + 0.17);
    }
  };
  ring = { audio, timer: setInterval(chime, 2200) };
  audio
    .resume()
    .then(chime)
    .catch(() => {});
}

function message(call, text) {
  if (call && current === call) element("call-status").textContent = text;
}

const hotkeys = { microphone: " (Ctrl+D)", camera: " (Ctrl+E)" };
function permits(call,source){
  const room=typeof call.room==="number" && rooms.get(call.room);
  if (!room) return true;
  const mediaOk = (source==="microphone"||source==="screen_audio"?room.audio_enabled:room.video_enabled)!==false;
  if (!mediaOk) return false;
  if (window.ChatRoles) {
    const bit = source === "microphone" ? ChatRoles.P.SPEAK : ChatRoles.P.VIDEO_SHARE;
    if (!ChatRoles.roomHas(room, bit)) return false;
  }
  return true;
}
function controls() {
  syncBackgroundKey();
  const displayed = Number(element("voice-page").dataset.room);
  const displayedRoom = rooms.get(displayed);
  const canConnect = !displayedRoom || !window.ChatRoles || ChatRoles.roomHas(displayedRoom, ChatRoles.P.CONNECT_VOICE);
  element("enter-voice").disabled = !online || Boolean(current || invitation) || !canConnect;
  element("join-call").disabled = !online || Boolean(current || invitation);
  element("dial").querySelector('[value="call"]').disabled = !online || Boolean(current || invitation);
  element("dial").querySelector('[value="chat"]').disabled = !online;
  element("call-panel").hidden = !current;
  const switchScreen = element("switch-screen");
  switchScreen.hidden = Boolean(window.PrivateChatMobile) || !current?.local.has("screen");
  switchScreen.disabled = switchScreen.hidden || current.busy.has("screen") || !permits(current,"screen");
  element("conversation").classList.toggle("in-this-room", Boolean(current && current.room === displayed));
  if (!current) return;
  for (const [id, source] of [
    ["mic", "microphone"],
    ["camera", "camera"],
    ["screen", "screen"],
  ]) {
    const button = element(id);
    const local = current.local.get(source);
    const active = source === "microphone" ? Boolean(local?.producer.track?.enabled) : Boolean(local);
    const label =
      source === "screen"
        ? active
          ? "Dejar de compartir"
          : "Compartir pantalla"
        : (active ? "Desactivar " : "Activar ") + labels[source].toLowerCase();
    const action = source === "microphone" && local && element("ptt").checked ? "Desconectar micrófono" : label;
    button.setAttribute("aria-label", action);
    button.title = action + (window.PrivateChatMobile ? "" : hotkeys[source] || "");
    button.setAttribute("aria-pressed", String(active));
    button.disabled = (!active && !permits(current,source)) || !current.send || current.busy.has(source) || (source === "microphone" && current.muted);
  }
  const talk = element("talk");
  talk.disabled = !current.send || current.muted || !permits(current,"microphone");
  talk.setAttribute("aria-pressed", String(Boolean(current.pttHeld && current.local.get("microphone")?.producer.track?.enabled)));
}

function request(call, name, data = {}, endOnTimeout = true) {
  if (current !== call) return Promise.reject(new Error("La llamada terminó."));
  const request = ++sequence;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      call.pending.delete(request);
      reject(new Error("El servidor de llamadas tardó demasiado en responder."));
      if (endOnTimeout) leave(call, true, "Se interrumpió la señalización de la llamada.");
    }, 15000);
    const finish = (result, error) => {
      clearTimeout(timer);
      call.pending.delete(request);
      if (error) reject(new Error(error));
      else resolve(result);
    };
    call.pending.set(request, finish);
    call
      .rpc({ type: "call", session: call.token, room: call.room, request, action: { name, ...data } })
      .catch((err) => finish(null, String(err)));
  });
}

function leave(call, notify, detail = "") {
  if (!call || current !== call) return;
  if (notify) {
    if (typeof call.room === "string") call.rpc({ type: "hangup", id: call.room }).catch(() => {});
    else
      call
        .rpc({
          type: "call",
          session: call.token,
          room: call.room,
          request: ++sequence,
          action: { name: "leave" },
        })
        .catch(() => {});
  }
  if(element("share-dialog").open) element("share-dialog").close("cancel");
  call.sounds.close();
  for(const timer of call.retryScreen.values()) clearTimeout(timer);
  clearTimeout(call.activityTimer);
  voiceDirectory.activity(undefined, new Set());
  call.streams.close();
  floatPanel(false);
  releaseAudio(call,"microphone"); releaseAudio(call,"screen_audio");
  current = undefined;
  for (const finish of call.pending.values()) finish(null, "La llamada terminó.");
  call.desktop?.stop();
  speaking(false);
  for (const { producer,draw,stopHealth } of call.local.values()) {stopHealth?.();draw?.close?.();producer.close();}
  for (const remote of call.remote.values()) {remote.stopHealth?.();remote.draw?.close?.();remote.consumer.close();}
  call.send?.close();
  call.recv?.close();
  element("call-media").replaceChildren();
  element("participants").textContent = "";
  element("play-media").hidden = true;
  controls();
  if (detail) call.status(detail);
}

function showTrack(call, track, caption, own, key) {
  const video = track.kind === "video";
  if (own && !video) return;
  const media = document.createElement(video ? "video" : "audio");
  media.autoplay = true;
  media.playsInline = true;
  media.muted = own;
  media.srcObject = new MediaStream([track]);
  if (!own && !video && media.setSinkId && element("audiooutput").value)
    media.setSinkId(element("audiooutput").value).catch(() => {});
  let node = media;
  if (video) {
    node = document.createElement("figure");
    const label = document.createElement("figcaption");
    label.textContent = caption;
    node.append(videoViewport(media), label);
    call.streams.decorate(node,key,caption);
  }
  element("call-media").append(node);
  media.play().catch(() => {
    if (media.isConnected) element("play-media").hidden = false;
  });
  return node;
}

function desiredTracks(call) {
  const wanted = new Map();
  for (const [id, member] of Object.entries(call.members)) {
    if (id === call.id) continue;
    for (const [source, producerId] of Object.entries(member.tracks)) {
      const key = streamKey(id,source);
      if (!call.streams.hidden.has(key)) wanted.set(producerId, {memberId:id, key, caption: member.username + " · " + labels[source], source});
    }
  }
  return wanted;
}

async function updateSpeakers(call) {
  if (current !== call || typeof call.room !== "number") return;
  const active = new Set();
  const now = performance.now();
  await Promise.all(Object.entries(call.members).map(async ([id, member]) => {
    const producer = member.tracks.microphone;
    if (!producer) return;
    if (id === call.id) {
      if (call.local.get("microphone")?.producer.track.enabled && now < call.localSpeechUntil)
        active.add(String(member.account));
      return;
    }
    const remote = call.remote.get(producer);
    if (!remote) return;
    try {
      const receiver = remote.consumer.rtpReceiver;
      const source = receiver.getSynchronizationSources?.()[0];
      let level = source?.audioLevel;
      if (level == null) {
        const stats = await receiver.getStats();
        level = [...stats.values()].find(row => row.type === "inbound-rtp")?.audioLevel;
      } else if (now - source.timestamp > 400) level = 0;
      if (level > 0.005) remote.speechUntil = now + 300;
      if (now < remote.speechUntil) active.add(String(member.account));
    } catch { /* The receiver may close while its stats are being read. */ }
  }));
  if (current !== call) return;
  voiceDirectory.activity(call.room, active);
  for (const tile of element("participants").children) tile.classList.toggle("speaking", active.has(tile.dataset.account));
  call.activityTimer = setTimeout(() => updateSpeakers(call), 130);
}

function volumeKey(member) {
  return "call-volume/"+JSON.stringify([element("address").value,element("identity").textContent,member.account]);
}
function participantVolume(member, source) {
  const key=volumeKey(member);
  const value=Number(localStorage.getItem(key+"/"+source) ?? localStorage.getItem(key) ?? 100);
  return Number.isFinite(value)?Math.max(0,Math.min(1,value/100)):1;
}
function isLocalMuted(account) {
  return localStorage.getItem(volumeKey({account})+"/muted") === "1";
}
function setLocalMuted(account, muted) {
  const key = volumeKey({account})+"/muted";
  if (muted) localStorage.setItem(key,"1");
  else localStorage.removeItem(key);
  if (!current) return;
  for (const member of Object.values(current.members)) {
    if (member.account !== account) continue;
    for (const source of ["microphone","screen_audio"]) {
      const player = current.remote.get(member.tracks[source])?.node;
      if (player) player.muted = muted;
    }
  }
  if (muted) current.sounds.stopSender(account);
  renderMembers(current);
}
// Volume, local silence and moderation for one participant.
function personControls(call, id) {
  const member = call.members[id], own = call.members[call.id];
  const box = document.createElement("div");
  box.className = "person-controls";
  if (!member) return box;
  const muted = call.silenced.includes(member.account);
  const title = document.createElement("strong");
  title.textContent = member.display_name || member.username;
  box.append(title);
  for (const [source,caption] of [["microphone","Voz"],["screen_audio","Audio compartido"]]) {
    const label=document.createElement("label"), volume=document.createElement("input");
    label.className="person-volume"; label.append(caption);
    volume.type="range"; volume.min="0"; volume.max="100";
    volume.value=String(Math.round(participantVolume(member,source)*100));
    volume.className="participant-volume"; volume.dataset.source=source; volume.title=caption+" de "+member.username;
    volume.setAttribute("aria-label",volume.title);
    volume.oninput=()=>{
      localStorage.setItem(volumeKey(member)+"/"+source,volume.value);
      for(const participant of Object.values(call.members)) {
        if(participant.account!==member.account) continue;
        const player=call.remote.get(participant.tracks[source])?.node;
        if(player) player.volume=Number(volume.value)/100;
      }
    };
    label.append(volume); box.append(label);
  }
  const option = (text, checked, description, change) => {
    const toggle = document.createElement("label"), check = document.createElement("input");
    toggle.className = "sound-mute";
    check.type = "checkbox"; check.checked = checked;
    check.setAttribute("aria-label", description);
    check.onchange = () => change(check);
    toggle.append(check, text);
    box.append(toggle);
  };
  option("Silenciar para mí", isLocalMuted(member.account), "Silenciar a "+member.username+" solo para vos",
    check => setLocalMuted(member.account, check.checked));
  const soundMuted = call.sounds.mutes.has(member.account);
  option("Silenciar sonidos", soundMuted, "Silenciar sonidos de "+member.username, async check => {
    check.disabled = true;
    try { await request(call,"mute_sounds",{sender:member.account,muted:check.checked},false); }
    catch(e) { check.checked = soundMuted; message(call,e.message); }
    finally {check.disabled = false;}
  });
  if (own && own.rank > member.rank && own.account !== member.account) {
    const actions = document.createElement("div");
    actions.className = "person-moderation menu";
    for (const [operation, text] of [
      [muted ? "unmute" : "mute", muted ? "Permitir audio" : "Silenciar"],
      ["disconnect", "Desconectar"],
      ["kick", "Expulsar"],
    ]) {
      const button = document.createElement("button");
      button.type = "button";
      button.dataset.operation = operation;
      button.textContent = text;
      button.setAttribute("aria-label", text + " a " + member.username);
      button.onclick = () =>
        request(call, "moderate", { participant: id, operation }).catch((err) =>
          message(call, err.message),
        );
      actions.append(button);
    }
    const destinations = listVoiceRooms().filter(r => r.id !== call.room);
    if (destinations.length) {
      const select = document.createElement("select");
      select.setAttribute("aria-label", "Mover a " + member.username + " a la sala");
      for (const r of destinations) select.add(new Option(r.name,r.id));
      const move = document.createElement("button");
      move.type = "button"; move.textContent = "Mover a esa sala";
      move.setAttribute("aria-label","Mover a " + member.username);
      move.onclick = () => request(call,"moderate",{participant:id,operation:"move",destination:Number(select.value)}).catch(err=>message(call,err.message));
      actions.append(select,move);
    }
    box.append(actions);
  }
  return box;
}
// The popover that carries a participant's controls. Video tiles build theirs when it opens.
function personMenu(call, id, onDemand) {
  const member = call.members[id];
  const menu = document.createElement("details"), summary = document.createElement("summary"), body = document.createElement("div");
  const label = "Controles de " + (member?.display_name || member?.username || "participante");
  menu.className = "popover person-menu";menu.dataset.participant = id;
  summary.className = "stream-action";summary.title = label;summary.setAttribute("aria-label", label);
  summary.append(icon("sliders"));
  body.className = "popover-body";
  menu.append(summary, body);
  if (onDemand) menu.addEventListener("toggle", () => body.replaceChildren(...(menu.open ? [personControls(call, id)] : [])));
  else body.append(personControls(call, id));
  return menu;
}
// A participant with a video on screen is represented by that tile, not by a photo tile.
function syncPersonTiles(call) {
  if (current !== call) return;
  for (const tile of element("participants").children) {
    const covered = call.streams.showing(tile.dataset.participant);
    if (tile.hidden === covered) continue;
    tile.hidden = covered;
    const member = call.members[tile.dataset.participant];
    if (!covered && member)
      for (const volume of tile.querySelectorAll(".participant-volume"))
        volume.value = String(Math.round(participantVolume(member, volume.dataset.source) * 100));
  }
}
function renderMembers(call) {
  const own = call.members[call.id];
  call.muted = own && call.silenced.includes(own.account);
  if (call.muted) {
    call.pttHeld = false;
    call.pttOpenedMic = false;
    for (const source of ["microphone", "screen_audio"]) {
      releaseAudio(call,source);
      call.local.get(source)?.producer.close();
      call.local.delete(source);
    }
  }
  const list = element("participants");
  const drawn = new Map(Array.from(list.children, node => [node.dataset.participant, node]));
  const destinations = listVoiceRooms().filter(r => r.id !== call.room);
  const rows = Object.entries(call.members).map(([id, member]) => {
    const self = id === call.id;
    const muted = call.silenced.includes(member.account);
    const state = muted ? "muted" : member.tracks.microphone ? "on" : "off";
    const moderated = Boolean(own && own.rank > member.rank && own.account !== member.account);
    const soundMuted = call.sounds.mutes.has(member.account);
    const localMuted = !self && isLocalMuted(member.account);
    const display = member.display_name || member.username;
    const signature = JSON.stringify([member.username, display, member.avatar, self, soundMuted, localMuted, state, moderated, moderated && destinations.map(r => [r.id, r.name])]);
    const previous = drawn.get(id);
    if (previous?.dataset.signature === signature) return previous;
    // A square tile, like a stream without video: photo, name and microphone state.
    const node = document.createElement("div");
    node.className = "person";
    node.dataset.participant = id;node.dataset.signature = signature;node.dataset.account = String(member.account);
    node.dataset.mic = state;node.dataset.localMuted = String(localMuted);node.dataset.self = String(self);
    node.hidden = Boolean(previous?.hidden);
    if (previous?.classList.contains("speaking")) node.classList.add("speaking");
    const photo = document.createElement("span"), label = document.createElement("div"), name = document.createElement("span"), audio = document.createElement("small");
    photo.className = "avatar person-photo";
    avatar(photo, display, member.avatar);
    label.className = "person-label";name.className = "person-name";
    name.textContent = display + (self ? " · vos" : "");
    audio.textContent = muted ? "Silenciado" : member.tracks.microphone ? "Micrófono activo" : "Micrófono apagado";
    if (localMuted) audio.textContent = "Silenciado solo para vos";
    node.title = member.username + " · " + audio.textContent;
    const mic = icon(state === "on" ? "mic" : "mic-off");mic.classList.add("person-mic");
    name.append(audio);label.append(name, mic);node.append(photo, label);
    if (!self) {
      // The controls open over the tile: click, tap, the keyboard or the context menu.
      const menu = personMenu(call, id, false);
      menu.open = Boolean(previous?.querySelector(".person-menu")?.open);
      node.append(menu);
      node.onclick = event => { if (!event.target.closest(".person-menu")) menu.open = !menu.open; };
      node.oncontextmenu = event => { event.preventDefault(); menu.open = true; };
    }
    return node;
  });
  rows.forEach((row, index) => { if (list.children[index] !== row) list.insertBefore(row, list.children[index] || null); });
  while (list.children.length > rows.length) list.lastElementChild.remove();
  // Menus opened from a video tile are built on demand. Refresh them unless they are in use.
  for (const menu of element("call-media").querySelectorAll("details.person-menu[open]")) {
    const body = menu.lastElementChild;
    if (!body.contains(document.activeElement)) body.replaceChildren(personControls(call, menu.dataset.participant));
  }
  call.streams.update();
  controls();
}

async function reconcile(call) {
  if (!call.recv || current !== call || call.syncing) return;
  call.syncing = true;
  try {
    do {
      call.changed = false;
      const wanted = desiredTracks(call);
      for (const [id, remote] of call.remote) {
        if (wanted.has(id) && !remote.rebuild) continue;
        remote.stopHealth?.();
        remote.draw?.close?.();
        remote.consumer.close();
        remote.node?.remove();
        call.remote.delete(id);
        await request(call, "unconsume", { producerId: id }, !remote.rebuild).catch(() => {});
      }
      for (const [id, { memberId, caption, source, key }] of wanted) {
        const stillWanted = () => call.members[memberId]?.tracks[source] === id && !call.streams.hidden.has(key);
        if (current !== call) return;
        if (call.remote.has(id) || !stillWanted()) continue;
        const rebuilding=call.rebuildAfter.has(id);
        let consumer, node, draw;
        try {
          const options = await request(call, "consume", {
            producerId: id,
            rtpCapabilities: call.device.recvRtpCapabilities,
          }, !rebuilding);
          consumer = await call.recv.consume(options);
          if (current !== call) {
            consumer.close();
            return;
          }
          if (stillWanted()) await request(call, "resume", { consumerId: consumer.id }, !rebuilding);
          if (current !== call || !stillWanted()) {
            consumer.close();
            if (current === call) await request(call, "unconsume", {producerId:id}, false).catch(() => {});
            continue;
          }
          node = showTrack(call,consumer.track, caption, false,key);
          if(node?.tagName==="AUDIO") {
            node.volume=participantVolume(call.members[memberId],source);
            node.muted=isLocalMuted(call.members[memberId].account);
          }
          draw =
            source === "screen" ? screenPen(call,node,id,false) : undefined;
          const remote={consumer,node,draw};
          call.remote.set(id,remote);
          if(source==="screen") {
            remote.stopHealth=watchScreen({endpoint:consumer,video:node.querySelector("video"),producerId:id,
              signal:call.healthSignal,recovering:rebuilding,canRebuild:()=>performance.now()>=(call.rebuildAfter.get(id) ?? 0),rebuild:()=>{
                if(current!==call || !stillWanted() || call.remote.get(id)!==remote) return;
                const now=performance.now();
                for(const [producer,until] of call.rebuildAfter) if(until<=now)call.rebuildAfter.delete(producer);
                if(call.rebuildAfter.has(id))return;
                call.rebuildAfter.set(id,now+45000);
                remote.rebuild=true;call.changed=true;reconcile(call);
              }});
          }
        } catch (err) {
          draw?.close?.();
          consumer?.close();
          node?.remove();
          if (current === call) {
            await request(call, "unconsume", { producerId: id }, !rebuilding).catch(() => {});
            if (stillWanted()) {
              if(rebuilding) {
                // A signaling hiccup during repair must not hide the chosen stream.
                clearTimeout(call.retryScreen.get(id));
                call.retryScreen.set(id,setTimeout(()=>{
                  call.retryScreen.delete(id);
                  if(current===call && stillWanted()){call.changed=true;reconcile(call);}
                },10000));
              } else if (source==="camera" || source==="screen") call.streams.hidden.add(key);
              message(call, "No se pudo recibir " + caption + ". " + err.message);
            }
          }
        }
      }
    } while (call.changed && current === call);
  } finally {
    call.syncing = false;
    if(current === call) call.streams.update();
  }
}

function setupTransport(call, transport, sending) {
  transport.on("connect", ({ dtlsParameters }, done, fail) => {
    request(call, "connect", { sending, dtlsParameters }).then(done, fail);
  });
  transport.on("connectionstatechange", (state) => {
    if (state === "failed") leave(call, true, "Se perdió la conexión WebRTC. Podés volver a entrar.");
  });
  if (sending)
    transport.on("produce", ({ rtpParameters, appData }, done, fail) => {
      request(call, "publish", { source: appData.source, rtpParameters }).then(done, fail);
    });
  return transport;
}

function releaseAudio(call,source) {
  if(source==="microphone") {
    call.voice?.stop(); call.voice=undefined;
    element("mic-level").value=-90;
    if(!micTest) element("mic-test-hint").textContent=testHint;
  }
  if(source==="screen_audio") { call.loopback?.stop(); call.loopback=undefined; }
}
async function stop(call, source) {
  if (source === "microphone") {
    call.pttOpenedMic = false;
    call.pttHeld = false;
    call.localSpeechUntil = 0;
  }
  releaseAudio(call,source);
  const local = call.local.get(source);
  if (!local) return;
  call.local.delete(source);
  local.stopHealth?.();
  local.draw?.close?.();
  local.producer.close();
  local.node?.remove();
  call.streams.update();
  if (source === "screen") {
    await call.desktop?.stop();
    call.desktop = undefined;
    await stop(call, "screen_audio");
  }
  await request(call, "stop", { source });
}

function videoBitrate(call, source) {
  const kbps = Number(element("bitrate").value);
  return kbps * (source === "screen" ? 860 : 1000);
}
async function publish(call, source, track, nativeProducer) {
  if (current !== call) {
    track.stop();
    return;
  }
  const options = { track, appData: { source } };
  if (track.kind === "video") {
    const maxBitrate = videoBitrate(call,source);
    if (source === "screen") options.encodings = [{maxFramerate:Number(element("fps").value), ...(maxBitrate ? {maxBitrate} : {})}];
    else if (maxBitrate) options.encodings = [{ maxBitrate }];
    track.contentHint = source === "screen" ? element("content-hint").value : "motion";
    const preferred = element("video-codec").value;
    options.codec = call.device.sendRtpCapabilities.codecs.find((codec) => codec.mimeType === preferred);
  }
  if (source === "microphone" && (element("ptt").checked || call.pttOpenedMic)) track.enabled = false;
  const producer = nativeProducer || await call.send.produce(options);
  if (source === "screen" && producer.rtpSender) {
    const params = producer.rtpSender.getParameters();
    params.degradationPreference = track.contentHint === "motion" ? "maintain-framerate" : "maintain-resolution";
    try { await producer.rtpSender.setParameters(params); }
    catch (err) { console.debug("Preferencia de calidad WebRTC:", String(err)); }
  }
  if (current !== call || (track.kind === "audio" && call.muted)) {
    producer.close();
    releaseAudio(call,source); return;
  }
  const node = showTrack(call,track, "Tu " + labels[source].toLowerCase(), true,streamKey(call.id,source));
  const draw =
    source === "screen" ? screenPen(call,node,producer.id,true) : undefined;
  if (nativeProducer) call.desktop.observePreview(node.querySelector("video"));
  const stopHealth=source==="screen" ? watchScreen({endpoint:producer,video:node.querySelector("video"),
    producerId:producer.id,sending:true,backend:call.desktop?.backend,signal:call.healthSignal}) : undefined;
  call.local.set(source, { producer, node, draw, stopHealth, quality: track.kind === "video" ? videoQuality(source) : undefined });
  if (source === "microphone") {
    if ((call.pttOpenedMic && !element("ptt").checked) || !permits(call,source)) {
      await stop(call,source);
      return;
    }
    track.enabled = !element("ptt").checked || Boolean(call.pttHeld);
    if (track.enabled && call.pttHeld && element("ptt-tone").checked) call.voice?.cue(true);
  }
  call.streams.update();
  producer.on?.("trackended", () => {
    if (current === call && call.local.get(source)?.producer === producer)
      stop(call, source)
        .catch((err) => message(call, err.message))
        .finally(controls);
  });
}

async function chooseSource(call) {
  const dialog = element("share-dialog");
  const mode = element("capture-mode");
  const list = element("capture-window");
  const audio = element("share-audio");
  const info = element("share-status");
  const monitors=element("share-monitor");monitors.replaceChildren();
  let message = "Buscando ventanas…";
  let active = true;
  const update = () => {
    const choosing = mode.value === "window";
    element("share-audio-scope").hidden=!choosing || !audio.checked;
    element("share-audio-description").textContent=choosing?"Elegí qué sonido incluir en la transmisión.":"Incluye el sonido del equipo.";
    element("monitor-field").hidden=choosing || monitors.options.length<2;
    element("window-field").hidden = !choosing;
    element("share-ok").disabled = choosing && !list.querySelector("input:checked");
    info.textContent = choosing ? message : "";
  };
  list.replaceChildren();
  element('share-audio-source').value='app';
  audio.onchange = list.onchange = mode.onchange = update;
  mode.value = "monitor";
  audio.checked = false;
  audio.disabled = Boolean(call.muted) || !permits(call,'screen_audio');
  update();
  dialog.returnValue = "cancel";
  const closed = new Promise(resolve => dialog.addEventListener("close", () => {
    active = false;
    resolve(dialog.returnValue);
  }, {once:true}));
  dialog.showModal();
  window.__TAURI__.core.invoke("capture_monitors").then(rows=>{
    if(active){for(const [id,label] of rows)monitors.add(new Option(label,id));update();}
  }).catch(()=>{});
  window.__TAURI__.core.invoke("capture_windows").then(windows => {
    if (!active) return;
    for (const [id,title] of windows) {
      const row = document.createElement("label");
      const name = document.createElement("span");
      const radio = document.createElement("input");
      radio.type = "radio"; radio.name = "share-window"; radio.value = id;
      name.textContent = title; row.title = title;
      row.append(radio,name); list.append(row);
    }
    message = windows.length ? "" : "No hay ventanas disponibles.";
    update();
  }).catch(err => {
    if (!active) return;
    message = "No se pudo listar las ventanas. " + err;
    update();
  });
  if (await closed !== "share" || current !== call) return null;
  const choice = mode.value === "window" ? list.querySelector("input:checked") : null;
  if (mode.value === "window" && !choice) return null;
  return {windowId:choice?.value ?? null, monitorId:choice?null:monitors.value || null,audio:audio.checked && !call.muted,
    audioWindow:choice && element('share-audio-source').value==='app' ? choice.value : null,
    title:choice?.parentElement.title ?? monitors.selectedOptions[0]?.textContent ?? "Monitor principal"};
}
const threshold = () => element("vad").checked ? (element("auto-gate").checked ? "auto" : Number(element("threshold").value)) : null;
const shareLabel=share=>share.audioWindow ? " · Audio de la aplicación" : " · Audio del equipo";
function meterReading(db,cutoff) {
  element("mic-level").value=db;
  if(threshold()==="auto" && Number.isFinite(cutoff)){
    element("mic-level").low=cutoff;element("threshold-label").textContent=Math.round(cutoff)+" dBFS · automático";
  }
}
async function toggle(source, confirmedShare, chooseReplacement = false) {
  const call = current;
  if (!call?.send || call.busy.has(source) || (source==="microphone" && call.muted) || (!call.local.has(source) && !permits(call,source))) return;
  if (source === "microphone") stopMicTest();
  call.busy.add(source);
  controls();
  let stream;
  try {
    if (call.local.has(source)) {
      if (chooseReplacement) {
        confirmedShare = await chooseSource(call);
        if (!confirmedShare || current !== call || !call.local.has(source) || !permits(call,source)) return;
      }
      await stop(call, source);
      if (!chooseReplacement || current !== call || !permits(call,source)) return;
    }
    const width = Number(element("resolution").value),
      height = width === 480 ? 360 : width === 640 ? 480 : (width * 9) / 16,
      fps = Number(element("fps").value);
    const video = { width: { ideal: width }, height: { ideal: height }, frameRate: { ideal: fps, max: fps } };
    const device = (id) => (element(id).value ? { deviceId: { exact: element(id).value } } : {});
    if (source === "screen" && window.PrivateChatMobile) return;
    if (source === "screen") {
      const share=confirmedShare || await chooseSource(call);
      if(!share || current!==call) return;
      call.share={...share,width};
      const active=()=>current===call;
      const failed=detail=>{if(active()){stop(call,"screen").catch(()=>{}).finally(controls);message(call,detail);}};
      const codec=element("video-codec").value;
      if (["video/H264","video/AV1"].includes(codec)) {
        const kbps=Number(element("bitrate").value) || Math.min(16000,Math.round(width*height*fps/5500));
        try {call.desktop=await nativeScreen({width,height,fps,kbps,codec,windowId:share.windowId,monitorId:share.monitorId},call,request,active,failed);}
        catch(err){if(!active()) return; console.warn("Captura D3D11:",String(err));}
      }
      if (!call.desktop) {
        call.desktop=await captureDesktop({width,height,fps,windowId:share.windowId,monitorId:share.monitorId},active,failed);
        call.desktop.backend+=" · Compatibilidad I420";
      }
      stream=call.desktop.stream;
      if (share.audio && !call.muted && permits(call, "screen_audio")) {
        call.loopback=await systemAudio(detail=>{stop(call,"screen_audio").catch(()=>{});message(call,detail);},share.audioWindow,Number(element("share-gain").value));
        stream.addTrack(call.loopback.track);
      }
    }
    else if (source === "camera")
      stream = await navigator.mediaDevices.getUserMedia({ video: { ...video, ...device("videoinput") } });
    else
      stream = await navigator.mediaDevices.getUserMedia({
        audio: {
          echoCancellation: true,
          noiseSuppression: false,
          autoGainControl: false, channelCount:1,
          ...device("audioinput"),
        },
      });
    if (current !== call) {
      if (source === "screen") { call.desktop?.stop(); releaseAudio(call, "screen_audio"); }
      stream.getTracks().forEach(t => t.stop());
      return;
    }
    let track = source === "microphone" ? stream.getAudioTracks()[0] : stream.getVideoTracks()[0];
    if (!track) throw new Error("El dispositivo no entregó una pista.");
    if(source==="microphone") {
      if (call.muted || !permits(call, source) || (call.pttOpenedMic && !element("ptt").checked)) {
        stream.getTracks().forEach(t => t.stop());
        return;
      }
      call.voice=await processVoice(stream,element("noise").checked,threshold(),({db,cutoff,open})=>{
        if(current!==call) return;
        meterReading(db,cutoff);
        if(open && db >= (cutoff ?? -46) && call.local.get("microphone")?.producer.track.enabled && Number(element("mic-gain").value)>0)
          call.localSpeechUntil = performance.now()+300;
      },Number(element("mic-gain").value));
      track=call.voice.track;
    }
    if(current!==call || (source==="microphone" && (call.muted || !permits(call,source) || (call.pttOpenedMic && !element("ptt").checked)))) {
      releaseAudio(call,source);
      if(source==="screen"){call.desktop?.stop();releaseAudio(call,"screen_audio");}
      stream.getTracks().forEach(t=>t.stop());return;
    }
    await publish(call, source, track, source==="screen" ? call.desktop?.producer : undefined);
    if (source === "screen" && stream.getAudioTracks().length)
      await publish(call, "screen_audio", stream.getAudioTracks()[0]);
    message(
      call,
      source === "screen" && call.desktop ? call.share.title + " · " + call.desktop.backend + (call.local.has("screen_audio") ? (shareLabel(call.share)) : " · Sin audio del equipo") : "",
    );
  } catch (err) {
    if (!call.local.has(source)) releaseAudio(call,source);
    if (source === "screen" && !call.local.has("screen_audio")) releaseAudio(call,"screen_audio");
    if (source === "screen" && !call.local.has(source)) {
      const native=call.desktop?.producer;
      await call.desktop?.stop();
      call.desktop = undefined;
      if(native && current===call) await request(call,"stop",{source:"screen"}).catch(()=>{});
    }
    for (const track of stream?.getTracks() || []) {
      if (![...call.local.values()].some((local) => local.producer.track === track)) track.stop();
    }
    message(call, labels[source] + ": " + (err.message || String(err)));
  } finally {
    if (source === "microphone" && !call.local.has(source)) call.pttOpenedMic = false;
    call.busy.delete(source);
    controls();
  }
}

async function join(room, name, rpc, status) {
  if (current || !online) return;
  const call = {
    room,
    token: crypto.randomUUID(),
    rpc,
    status,
    pending: new Map(),
    members: {},
    silenced: [],
    local: new Map(),
    remote: new Map(),
    rebuildAfter: new Map(),
    retryScreen: new Map(),
    busy: new Set(),
  };
  call.streams = new Streams(call,labels,()=>{
    call.changed=true;
    reconcile(call);
  },text=>message(call,text));
  call.streams.personMenu = id => personMenu(call, id, true);
  call.streams.onUpdate = () => syncPersonTiles(call);
  current = call;
  call.sounds = soundboard(call,(name,data)=>request(call,name,data,false),text=>message(call,text),isLocalMuted);
  element("call-title").textContent = "Llamada · " + name;
  message(call, "Conectando…");
  controls();
  try {
    const init = await request(call, "join");
    call.iceServers=init.iceServers || [];
    call.id = init.selfId;
    if(init.screenDiagnostics) call.healthSignal=data=>request(call,"screen_health",data,false);
    updateSpeakers(call);
    for (const sender of init.soundMutes || []) call.sounds.mutes.add(sender);
    call.sounds.load();
    await devices();
    if(current!==call) return;
    call.sounds.setOutput();
    renderMembers(call);
    call.device = new Device();
    await call.device.load({ routerRtpCapabilities: init.capabilities });
    if (current !== call) return;
    const codecs = [
      ...new Set(
        call.device.sendRtpCapabilities.codecs
          .map((codec) => codec.mimeType)
          .filter((mime) => /^video\/(H264|VP8|VP9|AV1)$/i.test(mime)),
      ),
    ];
    const select = element("video-codec");
    select.replaceChildren(...codecs.map((mime) => new Option(mime.split("/")[1].toUpperCase(), mime)));
    select.value = codecs.find((mime) => mime.toLowerCase() === "video/h264") || codecs[0] || "";
    call.recv = setupTransport(
      call,
      call.device.createRecvTransport({ ...init.recv, iceServers: init.iceServers }),
      false,
    );
    call.send = setupTransport(
      call,
      call.device.createSendTransport({ ...init.send, iceServers: init.iceServers }),
      true,
    );
    message(call, "Micrófono y cámara desactivados.");
    controls();
    await reconcile(call);
  } catch (err) {
    leave(call, true, "No se pudo iniciar la llamada. " + err.message);
  }
}

async function listDevices() {
  const devices = await navigator.mediaDevices.enumerateDevices();
  for (const kind of ["audioinput", "videoinput", "audiooutput"]) {
    const sel = element(kind),
      saved = sel.value || localStorage.getItem(kind);
    sel.replaceChildren(
      new Option("Predeterminado", ""),
      ...devices
        .filter((d) => d.kind === kind && d.deviceId)
        .map((d, i) => new Option(d.label || "Dispositivo " + (i + 1), d.deviceId)),
    );
    if ([...sel.options].some((o) => o.value === saved)) sel.value = saved;
    sel.onchange = () => {
      localStorage.setItem(kind, sel.value);
      if(kind==="audioinput" && current?.local.has("microphone")) restartSource("microphone");
      if(kind==="audioinput" && micTest) { stopMicTest(); startMicTest(); }
      if(kind==="videoinput" && current?.local.has("camera")) restartSource("camera");
      if (kind === "audiooutput")
        for (const player of element("call-media").querySelectorAll("audio"))
          player.setSinkId?.(sel.value).catch((e) => {element("device-status").textContent=e.message;});
    };
  }
}
let detecting;
async function devices(requestPermission=false) {
  if(detecting) return detecting;
  const info=element("device-status");
  detecting=(async()=>{
    let preview;
    try {
      await listDevices();
      if(requestPermission && !(await navigator.mediaDevices.enumerateDevices()).some(d=>d.kind==="audioinput" && d.label)) {
        preview=await navigator.mediaDevices.getUserMedia({audio:true});
        await listDevices();
      }
      info.textContent=element("audioinput").options.length<2 ? "Permití el acceso al micrófono para ver los dispositivos." : "";
    } catch(e) {info.textContent="Revisá los permisos de audio de la aplicación. " + (e.message || e);}
    finally {preview?.getTracks().forEach(t=>t.stop());}
  })().finally(()=>{detecting=undefined;});
  return detecting;
}
element("refresh-devices").onclick=()=>devices(true);

// The settings meter can listen without a call, through the same processing chain.
const testHint = element("mic-test-hint").textContent;
let micTest;
function stopMicTest() {
  if (!micTest) return;
  clearTimeout(micTest.timer);
  micTest.voice?.stop();
  micTest = undefined;
  element("mic-test").setAttribute("aria-pressed", "false");
  element("mic-test").textContent = "Probar micrófono";
  element("mic-test-hint").textContent = testHint;
  if (!current?.voice) element("mic-level").value = -90;
}
async function startMicTest() {
  const hint = element("mic-test-hint");
  if (current?.voice) { hint.textContent = "El medidor ya muestra tu micrófono en la llamada."; return; }
  const test = micTest = {};
  element("mic-test").setAttribute("aria-pressed", "true");
  element("mic-test").textContent = "Detener prueba";
  try {
    const id = element("audioinput").value;
    const stream = await navigator.mediaDevices.getUserMedia({audio:{echoCancellation:true,noiseSuppression:false,autoGainControl:false,channelCount:1,...(id ? {deviceId:{exact:id}} : {})}});
    if (micTest !== test) { stream.getTracks().forEach(t=>t.stop()); return; }
    const voice = await processVoice(stream,element("noise").checked,threshold(),({db,cutoff})=>{ if(micTest===test) meterReading(db,cutoff); },Number(element("mic-gain").value));
    if (micTest !== test) { voice.stop(); return; }
    test.voice = voice;
    test.timer = setTimeout(stopMicTest, 30000);
    hint.textContent = "Hablá para ver el nivel. Se detiene sola a los 30 segundos.";
    devices();
  } catch (e) {
    if (micTest !== test) return;
    stopMicTest();
    hint.textContent = "No se pudo abrir el micrófono. " + (e.message || e);
  }
}
element("mic-test").onclick = () => micTest ? stopMicTest() : startMicTest();
navigator.mediaDevices?.addEventListener("devicechange",()=>devices());
for (const id of ["fps", "resolution", "content-hint", "bitrate"]) {
  const sel = element(id);
  const saved = localStorage.getItem(id);
  if ([...sel.options].some((o) => o.value === saved)) sel.value = saved;
  sel.onchange = () => localStorage.setItem(id, sel.value);
}
function screenPen(call,node,id,own) {
  const desktop=own && !window.PrivateChatMobile ? lines=>window.__TAURI__.core.invoke("desktop_ink",{id,windowId:call.share.windowId,monitorId:call.share.monitorId,width:call.share.width,lines}) : undefined;
  return attachPen(node,(action,params)=>request(call,action,{producerId:id,...params}),own,detail=>message(call,detail),desktop);
}
function speaking(pressed) {
  const call = current;
  if (!call) return;
  const mode = element("ptt").checked;
  const allowed = Boolean(call.send && !call.muted && permits(call,"microphone"));
  call.pttHeld = Boolean(pressed && mode && allowed);
  const track = call.local.get("microphone")?.producer.track;
  if (track) {
    if (!mode && call.pttOpenedMic) {
      track.enabled = false;
      stop(call,"microphone").catch(err=>message(call,err.message)).finally(controls);
    } else {
      const next = allowed && (!mode || call.pttHeld);
      if(track.enabled!==next && mode && element("ptt-tone").checked) call.voice?.cue(next);
      track.enabled = next;
    }
  } else if (call.pttHeld && !call.busy.has("microphone")) {
    call.pttOpenedMic = true;
    toggle("microphone");
  }
  if (!track?.enabled) call.localSpeechUntil = 0;
  controls();
}
const pref = (key, fallback) => localStorage.getItem(key) ?? fallback;
let shortcut;
try {shortcut=JSON.parse(pref("voice-shortcut",'{"code":"KeyV","label":"V"}'));} catch {shortcut={code:"KeyV",label:"V"};}
let recordingKey=false, backgroundSpec="", backgroundQueue=Promise.resolve();
function virtualKey(code) {
  if(/^Key[A-Z]$/.test(code)||/^Digit[0-9]$/.test(code)) return code.charCodeAt(code.length-1);
  if(/^F(?:[1-9]|1[0-9]|2[0-4])$/.test(code)) return 111+Number(code.slice(1));
  if(/^Numpad[0-9]$/.test(code)) return 96+Number(code.slice(-1));
  return ({Space:32,PageUp:33,PageDown:34,End:35,Home:36,ArrowLeft:37,ArrowUp:38,ArrowRight:39,ArrowDown:40,Insert:45,Delete:46,Semicolon:186,Equal:187,Comma:188,Minus:189,Period:190,Slash:191,Backquote:192,BracketLeft:219,Backslash:220,BracketRight:221,Quote:222})[code];
}
function syncBackgroundKey(){
  if(window.PrivateChatMobile) return;
  const on=current?.send && !current.muted && permits(current,"microphone") && element("ptt").checked && element("ptt-background").checked && !recordingKey;
  const key=on && virtualKey(shortcut.code) || null;
  const mods=Number(!!shortcut.ctrl)+2*!!shortcut.alt+4*!!shortcut.shift+8*!!shortcut.meta;
  const spec=key ? [current.token,key,mods].join("/") : "";
  if(spec===backgroundSpec) return;
  backgroundSpec=spec;
  backgroundQueue=backgroundQueue.then(async()=>{
    if(spec!==backgroundSpec) return;
    const events=new window.__TAURI__.core.Channel();
    events.onmessage=pressed=>{if(spec===backgroundSpec && !document.hasFocus()) speaking(pressed);};
    await window.__TAURI__.core.invoke("set_background_shortcut",{key,modifiers:mods,events});
  }).catch(err=>{
    if (spec === backgroundSpec) backgroundSpec = "";
    element("key-status").textContent=String(err);
  });
}
function updateKey() {
  const pushToTalk=element("ptt").checked;
  element("ptt-key").textContent=recordingKey ? "Presioná una tecla…" : shortcut.label;
  element("ptt-key").setAttribute("aria-pressed",String(recordingKey));
  element("ptt-key").title="Cambiar el atajo para hablar";
  element("talk").textContent="Hablar · " + shortcut.label;
  element("talk").title="Mantené pulsado para hablar";
  element("talk").hidden=!pushToTalk;
  element("ptt-row").hidden=!pushToTalk;
  element("ptt-background-row").hidden=!pushToTalk || !!window.PrivateChatMobile;
  element("ptt-tone-row").hidden=!pushToTalk;
  if(pushToTalk && element("ptt-background").checked && !virtualKey(shortcut.code)) element("key-status").textContent="Este atajo sólo funciona con la aplicación en primer plano.";
  syncBackgroundKey();
}
// The meter turns green above the gate, so the threshold can be set by eye.
function gateMark() {
  const gated=element("vad").checked, meter=element("mic-level");
  const adaptive=gated && element("auto-gate").checked;
  element("auto-gate-row").hidden=!gated;element("threshold").disabled=adaptive;
  element("threshold-label").textContent=adaptive ? "Automático" : element("threshold").value+" dBFS";
  meter.low=gated ? Number(element("threshold").value) : -90;
  meter.high=0;meter.optimum=-1;
  element("threshold").closest(".level").dataset.vad=String(gated);
}
for(const [id,defaultValue] of [["noise",true],["vad",false],["ptt",false],["auto-gate",false],["ptt-tone",false],["ptt-background",false]]) {
  element(id).checked=pref("voice-"+id,String(defaultValue))==="true";
  element(id).onchange=()=>{
    localStorage.setItem("voice-"+id,String(element(id).checked));
    updateKey(); gateMark(); speaking(false); current?.voice?.threshold(threshold()); micTest?.voice?.threshold(threshold());
    if(id==="noise") { restartSource("microphone"); if(micTest) { stopMicTest(); startMicTest(); } }
  };
}
for(const id of ["mic-gain","share-gain"]) {
  const slider=element(id); slider.value=pref("voice-"+id,"100");
  slider.oninput=()=>{
    const n=Number(slider.value);localStorage.setItem("voice-"+id,String(n));
    slider.style.setProperty("--fill", (100*n/Number(slider.max))+"%");
    document.querySelector('output[for="'+id+'"]').textContent=n+"%";
    if(id==="mic-gain"){current?.voice?.setGain(n);micTest?.voice?.setGain(n);}
    else current?.loopback?.setGain(n);
  }; slider.oninput();
}
element("share-gain-row").hidden=!!window.PrivateChatMobile;
element("threshold").value=pref("voice-threshold","-50");
element("threshold").oninput=()=>{
  element("threshold-label").textContent=element("threshold").value+" dBFS";
  localStorage.setItem("voice-threshold",element("threshold").value);current?.voice?.threshold(threshold());
  micTest?.voice?.threshold(threshold());gateMark();
};
element("threshold").oninput();updateKey();
element("ptt-key").onclick=()=>{recordingKey=true;element("key-status").textContent="Presioná el nuevo atajo. Escape cancela.";updateKey();};
element("ptt-key").onblur=()=>{recordingKey=false;element("key-status").textContent="";updateKey();};
element("talk").onpointerdown=e=>{e.currentTarget.setPointerCapture(e.pointerId);speaking(true);};
element("talk").onlostpointercapture=()=>speaking(false);
element("talk").onkeydown=e=>{if(["Space","Enter"].includes(e.code)){e.preventDefault();e.stopPropagation();if(!e.repeat)speaking(true);}};
element("talk").onkeyup=e=>{if(["Space","Enter"].includes(e.code)){e.preventDefault();e.stopPropagation();speaking(false);}};
function keydown(e) {
  if(recordingKey) {
    e.preventDefault();
    if(["Control","Alt","Shift","Meta"].includes(e.key)) return;
    if(e.code!=="Escape" && e.code!=="Tab") {
      const label=[e.ctrlKey && "Ctrl",e.altKey && "Alt",e.shiftKey && "Shift",e.metaKey && "Win",e.code==="Space"?"Espacio":e.key.toUpperCase()].filter(Boolean).join(" + ");
      shortcut={code:e.code,ctrl:e.ctrlKey,alt:e.altKey,shift:e.shiftKey,meta:e.metaKey,label};
      localStorage.setItem("voice-shortcut",JSON.stringify(shortcut));
    }
    recordingKey=false;element("key-status").textContent="";updateKey();return;
  }
  if(e.code===shortcut.code && e.ctrlKey===!!shortcut.ctrl && e.altKey===!!shortcut.alt && e.shiftKey===!!shortcut.shift && e.metaKey===!!shortcut.meta && element("ptt").checked && !e.repeat && !e.target.closest?.("input,textarea,select,[contenteditable]")) {
    e.preventDefault();speaking(true);
  } else if(current && e.ctrlKey && !e.altKey && !e.shiftKey && !e.metaKey && !e.repeat && (e.code==="KeyD" || e.code==="KeyE")) {
    const source=e.code==="KeyD" ? "microphone" : "camera";
    e.preventDefault();
    if(!element(source==="camera" ? "camera" : "mic").disabled && !element("share-dialog").open) toggle(source);
  }
}
const modifierFlags = { Control: "ctrl", Shift: "shift", Alt: "alt", Meta: "meta" };
function keyup(e) {
  if (!current?.pttHeld) return;
  const mod = modifierFlags[e.key];
  if (e.code === shortcut.code || (mod && shortcut[mod])) speaking(false);
}
function bindKeys(win){win.addEventListener("keydown",keydown);win.addEventListener("keyup",keyup);win.addEventListener("blur",()=>speaking(false));win.addEventListener("focus",()=>speaking(false));}
bindKeys(window);
async function restartSource(source) {
  const call=current;
  if(!call?.local.has(source) || call.busy.has(source)) return;
  const share=call.share;
  await toggle(source);
  if(current===call && !call.local.has(source) && !(source==="microphone" && call.muted)) await toggle(source,share);
}
function videoQuality(source) {
  return [element("resolution").value,element("fps").value,element("video-codec").value,
    source === "screen" ? element("content-hint").value : ""].join("/");
}
async function applyVideoQuality(call, source) {
  const local = call?.local.get(source);
  if (!local || current !== call) return;
  const sender = local.producer.rtpSender;
  if (!sender || local.quality !== videoQuality(source)) return restartSource(source);
  const params = sender.getParameters();
  const maximum = videoBitrate(call,source);
  for (const encoding of params.encodings) {
    if (maximum) encoding.maxBitrate = maximum;
    else delete encoding.maxBitrate;
  }
  await sender.setParameters(params);
}
element("apply-quality").onclick=async()=>{
  const btn=element("apply-quality");btn.disabled=true;
  const call=current;
  try {await applyVideoQuality(call,"camera");await applyVideoQuality(call,"screen");}
  catch(e) {message(call,e.message);}
  finally {btn.disabled=false;element("quality-panel").open=false;}
};
if (window.PrivateChatMobile) {
  element("screen").hidden = true;
  element("capture-label").hidden = true;
}
element("mic").onclick = () => toggle("microphone");
element("camera").onclick = () => toggle("camera");
element("screen").onclick = () => toggle("screen");
element("switch-screen").onclick = () => toggle("screen", undefined, true);
element("leave-call").onclick = () => leave(current, true);
element("play-media").onclick = async () => {
  await current?.sounds.unlock();
  const players = element("call-media").querySelectorAll("video,audio");
  const results = await Promise.allSettled(Array.from(players, (player) => player.play()));
  element("play-media").hidden = results.every((r) => r.status === "fulfilled");
};

window.PrivateChatCalls = {
  isLocalMuted, setLocalMuted,
  createVoiceDirectory,
  join,
  room() { return current?.room; },
  dock() { if (panel.classList.contains("is-floating")) floatPanel(false); },
  devices,
  stopMicTest,
  mediaPermissions(room) {
    const call=current;if(call?.room!==room.id)return;
    for(const source of [...call.local.keys()]) if(!permits(call,source)) stop(call,source).catch(e=>message(call,e.message)).finally(controls);
    controls();
  },
  refreshRooms() { if(current) renderMembers(current); },
  configure(rpc, status, voiceRooms, selectVoice) {
    listVoiceRooms = voiceRooms; selectVoiceRoom = selectVoice;
    signal = rpc;
    report = status;
  },
  available(value) {
    online = value;
    controls();
  },
  resume(rooms) {
    const room = rooms.get(reconnectRoom);
    reconnectRoom = undefined;
    if (room) join(room.id, room.name, signal, report);
  },
  disconnect(reconnecting = false) {
    if (reconnecting && typeof current?.room === "number") reconnectRoom = current.room;
    else if (!reconnecting) reconnectRoom = undefined;
    online = false;
    invitation = undefined;
    stopMicTest();
    stopRinging();
    element("invitation").hidden = true;
    leave(current, false);
    controls();
  },
  receive(event) {
    if (event.type === "ready" || event.type === "my_rank") element("sound-upload").hidden = window.ChatRoles ? !ChatRoles.has(ChatRoles.P.ADD_SOUNDS) : !(event.rank >= 1);
    if (["call_sound","sound_mute","sounds_changed"].includes(event.type)) {
      if (current?.room === event.room) {
        if (event.type === "call_sound") current.sounds.play(event);
        else if (event.type === "sounds_changed") current.sounds.load();
        else { current.sounds.setMuted(event.sender,event.muted); renderMembers(current); }
      }
      return true;
    }
    if (event.type === "annotation") {
      if (current?.room === event.room) {
        const own = current.local.get("screen");
        const track = own?.producer.id === event.producer ? own : current.remote.get(event.producer);
        track?.draw?.(event.data);
      }
      return true;
    }
    if (event.type === "direct_state") {
      if (event.stage === "incoming" || event.stage === "outgoing") {
        if (current) return true;
        if (event.stage === "incoming" && ChatTools.callsMuted(event.peer)) return true;
        stopRinging();
        invitation = event;
        const incoming = event.stage === "incoming";
        element("ring-label").textContent = incoming
          ? event.peer + " te llama"
          : "Llamando a " + event.peer + "…";
        element("answer-call").hidden = !incoming;
        element("decline-call").textContent = incoming ? "Rechazar" : "Cancelar";
        element("invitation").hidden = false;
        if (incoming) {
          startRinging();
          if(!document.hasFocus() && window.Notification?.permission==="granted"){
            try{incomingNotice=new Notification(event.peer+" te llama",{tag:"call-"+event.id,body:"Abrí PrivateChat para responder."});incomingNotice.onclick=()=>window.focus();}catch{}
          }
        }
      } else {
        if (invitation?.id === event.id) {
          invitation = undefined;
          stopRinging();
          element("invitation").hidden = true;
          if (event.reason) report(event.reason);
        }
        if (event.stage === "accepted") {
          if (current) signal({ type: "hangup", id: event.id }).catch(report);
          else {
            invitation = undefined;
            stopRinging();
            element("invitation").hidden = true;
            join(event.id, event.peer, signal, report);
          }
        }
        if (event.stage === "ended" && current?.room === event.id) leave(current, false, event.reason);
      }
      controls();
      return true;
    }
    if (event.type === "call_result") {
      if (current?.token === event.session) current.pending.get(event.request)?.(event.data, event.error);
      return true;
    }
    if (event.type === "call_moved" || event.type === "call_disconnected") {
      if (current?.room === event.room) {
        leave(current,false);
        const target = event.type === "call_moved" && listVoiceRooms().find(r=>r.id === event.destination);
        if(target) {
          selectVoiceRoom(target.id);
          report("Un moderador te movió a " + target.name + ".");
          join(target.id,target.name,signal,report);
        } else report("Un moderador te desconectó de la llamada.");
      }
      return true;
    }
    if (event.type === "call_kicked") {
      if (current?.room === event.room) leave(current, false, "Un moderador te expulsó de la llamada.");
      return true;
    }
    if (event.type === "call_roster") {
      if (current?.room === event.room) {
        current.members = event.members;
        current.silenced = event.silenced;
        renderMembers(current);
        current.changed = true;
        reconcile(current);
      }
      return true;
    }
    return false;
  },
};
element("dial").onsubmit = (event) => {
  event.preventDefault();
  signal({
    type: event.submitter?.value === "chat" ? "private_chat" : "dial",
    username: element("dial-user").value.trim(),
  }).catch(report);
};
element("answer-call").onclick = () => {
  if (invitation) signal({ type: "answer", id: invitation.id, accept: true }).catch(report);
};
element("decline-call").onclick = () => {
  if (invitation)
    signal(
      invitation.stage === "incoming"
        ? { type: "answer", id: invitation.id, accept: false }
        : { type: "hangup", id: invitation.id },
    ).catch(report);
};
