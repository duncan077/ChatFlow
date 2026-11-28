"use strict";
const { invoke, Channel } = window.PrivateChatTransport || window.__TAURI__.core;
const el = id => document.getElementById(id);
const rooms = new Map();
const drafts = new Map();
const pending = new Map();
const time = new Intl.DateTimeFormat("es", { hour: "2-digit", minute: "2-digit" });
let session = 0, account, selected, ready = false, retryTimer, retryDelay = 1000;
let credentials, rank=0, loggingOut=false, loginBusy=false;
let savingProfile = Promise.resolve();
let readTimer, logoutTimer;

function status(text) {
  const notice = el("notice");
  notice.textContent = text;
  // Restart the fade so a repeated message is noticed again.
  notice.classList.remove("show");
  if (text) { void notice.offsetWidth; notice.classList.add("show"); }
}
function rpc(cmd) { return invoke("command", { command: cmd }); }
function sendCommand(cmd) { rpc(cmd).catch(error => status(String(error))); }

function updateBadge(r) {
  r.badge.hidden = !r.unread;
  r.badge.textContent = r.unread > 99 ? "99+" : String(r.unread);
}

let page = "text", backPage = "text", voiceRoom, friends = [];
const photos = new Map();
const photoHint = el("profile-file-hint").textContent;
function avatar(node, name, url) {
  delete node.dataset.photo;
  node.textContent = [...(name || "?")].slice(0,2).join("").toUpperCase();
  if (url?.startsWith("photo:")) {
    const id = url.slice(6); node.dataset.photo = id;
    if (!photos.has(id)) {
      if (photos.size >= 256) photos.delete(photos.keys().next().value);
      photos.set(id,null);
      // A request that could not be queued is asked again the next time the photo is drawn.
      rpc({type:"avatar",id}).catch(() => { if (photos.get(id) === null) photos.delete(id); });
    }
    url = photos.get(id);
  }
  // Only photos stored on the server are shown: a remote URL would tell its owner who is looking.
  if (!url?.startsWith("data:image/png;base64,")) return;
  const image = new Image();
  image.alt = ""; image.referrerPolicy = "no-referrer";
  image.onload = () => { if (node.contains(image)) image.hidden = false; };
  image.onerror = () => image.remove();
  image.hidden = true; node.append(image); image.src = url;
}
function profile(values) {
  const [name,url] = values || [];
  const username = el("identity").textContent;
  el("profile-name").value = name || "";
  el("profile-avatar").value = "";
  el("profile-form").dataset.photo = url?.startsWith("photo:") ? url : "";
  el("remove-avatar").hidden = !url;
  el("profile-file").value = "";
  el("profile-file-hint").textContent = photoHint;
  el("profile-handle").textContent = "@" + username;
  for (const id of ["avatar","profile-preview"]) avatar(el(id), name || username, url);
}
const voiceDirectory = PrivateChatCalls.createVoiceDirectory({
  rooms, avatar, send:sendCommand, identity:()=>({account,rank,online:ready}),
  activeRoom:()=>PrivateChatCalls.room(), leave:()=>el("leave-call").click(),
  isLocalMuted: accountId => PrivateChatCalls.isLocalMuted(accountId),
  setLocalMuted: (accountId, muted) => {
    PrivateChatCalls.setLocalMuted(accountId, muted);
    for (const room of rooms.values()) {
      if (room.people?.some(person => person.account === accountId)) voiceDirectory.render(room);
    }
  },
});
function callCount(r, count) {
  r.callers = count;
  r.count.hidden = !count;
  r.count.textContent = String(count);
  r.count.title = count + " en llamada";
  if (r.id === voiceRoom) el("voice-count").textContent = count ? count + (count === 1 ? " participante" : " participantes") : "La sala está libre.";
}
function menu(open) {
  el("chat").classList.toggle("menu-open",open);
  el("menu").setAttribute("aria-expanded",String(open));
  if (!open && el("sidebar").contains(document.activeElement)) el("menu").focus();
}
function showPage(next) {
  page = next;
  const overlay = next === "settings" || next === "friends";
  if (!overlay) backPage = next;
  el("page-close").hidden = !overlay;
  if (next !== "settings") PrivateChatCalls.stopMicTest();
  if(next==="settings" && !el("audio-pane").hidden) PrivateChatCalls.devices(true);
  menu(false);
  for (const [key,id] of [["text","text-page"],["voice","voice-page"],["friends","friends"],["settings","settings"]]) el(id).hidden = key !== next;
  if (next === "text") historyView.draw();
  el("conversation").dataset.page = next;
  const r = rooms.get(next === "voice" ? voiceRoom : selected);
  const title = next === "settings" ? "Ajustes" : next === "friends" ? "Amigos" : r?.name || "Conversaciones";
  el("room-title").textContent = title;
  el("section-label").textContent = {settings:"Preferencias",friends:"Contactos",voice:"Sala de voz",text:r?.private_chat ? "Mensaje directo" : "Canal de texto"}[next];
  if(r?.description && (next==="voice" || next==="text")) el("section-label").textContent=r.description;
  el("friends-nav").setAttribute("aria-current", String(next === "friends"));
  el("settings-nav").setAttribute("aria-current", String(next === "settings"));
  el("join-call").hidden = next !== "text" || !r?.private_chat;
  if (next === "voice" && r) {
    el("voice-page").dataset.room = String(r.id);
    el("conversation").classList.toggle("in-this-room",PrivateChatCalls.room() === r.id);
    el("voice-name").textContent = r.name;
    callCount(r,r.callers || 0);
  }
  for (const room of rooms.values()) room.button?.setAttribute("aria-current",String((next === "text" && room.id === selected) || (next === "voice" && room.id === voiceRoom)));
  if (next === "settings") {
    if (!el("channels-pane").hidden || !el("roles-pane").hidden) ChatRoles.refresh();
  }
  ChatRoles.applyActiveRoomPermissions();
}
function closePage() {
  if (backPage === "voice" && rooms.has(voiceRoom)) selectVoice(voiceRoom);
  else showPage("text");
}
function selectVoice(id) {
  if (PrivateChatCalls.room() === id) PrivateChatCalls.dock();
  voiceRoom = id; showPage("voice");
}
function buildRoomList() {
  voiceDirectory.reset();
  for (const id of ["rooms","voice-rooms","dm-rooms"]) el(id).replaceChildren();
  const managed = el("managed-channel"), previous = managed.value;
  managed.replaceChildren();
  for (const r of rooms.values()) {
    const group = r.voice_channel ? "voice-rooms" : r.private_chat ? "dm-rooms" : "rooms";
    const button = document.createElement("button");
    const name = document.createElement("span");
    name.className = "channel-name"; name.textContent = r.name;
    button.append(name); button.title = r.name; r.button = button;
    r.count = document.createElement("span"); r.count.className = "call-count";
    button.append(r.count); callCount(r,r.callers || 0);
    r.badge = document.createElement("small"); button.append(r.badge); updateBadge(r);
    button.onclick = () => r.voice_channel ? selectVoice(r.id) : openRoom(r.id);
    el(group).append(r.voice_channel ? voiceDirectory.mount(r,button) : button);
    if (!r.private_chat) managed.add(new Option((r.voice_channel ? "Voz · " : "Texto · ") + r.name,r.id));
  }
  if ([...managed.options].some(o => o.value === previous)) managed.value = previous;
  ChatTools.roomSettings();
  ChatRoles.renderChannelPicker();
  ChatRoles.renderChannelOverrides();
  el("dm-heading").hidden = !el("dm-rooms").children.length;
  PrivateChatCalls.refreshRooms();
}
function drawFriends(list) {
  friends = list;
  el("friend-count").textContent = String(list.length);
  el("friends-empty").hidden = !!list.length;
  el("friend-list").replaceChildren(...list.map(([username, name, url]) => {
    const row = document.createElement("li"), icon = document.createElement("span"), label = document.createElement("div");
    icon.className = "avatar"; avatar(icon,name || username,url);
    label.className = "friend-label";
    const strong = document.createElement("strong"), handle = document.createElement("small");
    strong.textContent = name || username; handle.textContent = "@" + username;
    label.append(strong,handle); row.append(icon,label);
    for (const [title,run] of [
      ["Chat",() => sendCommand({type:"private_chat",username})],
      ["Llamar",() => { if (el("join-call").disabled) return status("Terminá la llamada actual para iniciar otra."); sendCommand({type:"dial",username}); }],
      ["Quitar",() => { if(confirm("¿Quitar a " + username + " de tus amigos?")) sendCommand({type:"set_friend",username,added:false}); }]
    ]) {
      const b=document.createElement("button"); b.className="secondary"; b.textContent=title;
      b.setAttribute("aria-label",title+" · "+username); b.onclick=run; row.append(b);
    }
    return row;
  }));
}
el("menu").onclick = () => menu(!el("chat").classList.contains("menu-open"));
el("sidebar-backdrop").onclick = () => menu(false);
el("sidebar-close").onclick = () => menu(false);
{
  let touchStart;
  el("sidebar").addEventListener("touchstart", e => {
    if (e.touches.length === 1) touchStart = { x: e.touches[0].clientX, y: e.touches[0].clientY };
  }, { passive: true });
  el("sidebar").addEventListener("touchend", e => {
    if (!touchStart || !el("chat").classList.contains("menu-open")) return;
    const t = e.changedTouches[0];
    if (t) {
      const dx = t.clientX - touchStart.x, dy = t.clientY - touchStart.y;
      if (dx < -48 && Math.abs(dx) > Math.abs(dy) * 1.4) menu(false);
    }
    touchStart = undefined;
  }, { passive: true });
}
{
  let activeMessage;
  const setActiveMessage = next => {
    if (activeMessage === next) return;
    activeMessage?.classList.remove("is-active");
    activeMessage = next || undefined;
    activeMessage?.classList.add("is-active");
  };
  el("messages").addEventListener("click", e => {
    if (!window.matchMedia("(hover: none)").matches) return;
    if (e.target.closest("a, button, summary, details, input, video, img")) return;
    const li = e.target.closest("#messages > li");
    setActiveMessage(li && li !== activeMessage ? li : null);
  });
  document.addEventListener("pointerdown", e => {
    if (activeMessage && !activeMessage.contains(e.target)) setActiveMessage(null);
  });
}
if (window.visualViewport) {
  const syncViewport = () => {
    if (window.visualViewport.scale === 1) {
      document.documentElement.style.setProperty("--app-height", Math.round(window.visualViewport.height) + "px");
    }
  };
  window.visualViewport.addEventListener("resize", syncViewport);
  syncViewport();
}
{
  const themeQuery = window.matchMedia("(prefers-color-scheme: light)");
  const themeSelect = el("theme-mode");
  const themeMeta = document.querySelector('meta[name="theme-color"]');
  function applyTheme(mode) {
    const valid = mode === "light" || mode === "dark" ? mode : "system";
    if (valid === "system") delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = valid;
    const isLight = valid === "light" || (valid === "system" && themeQuery.matches);
    themeMeta?.setAttribute("content", isLight ? "#eef1f6" : "#0c0e12");
    if (themeSelect) themeSelect.value = valid;
  }
  const savedTheme = localStorage.getItem("theme") || "system";
  applyTheme(savedTheme);
  themeQuery.addEventListener("change", () => {
    if ((localStorage.getItem("theme") || "system") === "system") applyTheme("system");
  });
  if (themeSelect) {
    themeSelect.onchange = () => {
      localStorage.setItem("theme", themeSelect.value);
      applyTheme(themeSelect.value);
    };
  }
}
const openPopovers = () => document.querySelectorAll("details.popover[open]");
function placePopover(details) {
  const body = details.querySelector(":scope > .popover-body"), anchor = details.querySelector(":scope > summary");
  if (!body || !details.open) return;
  const at = anchor.getBoundingClientRect(), width = body.offsetWidth, height = body.offsetHeight;
  const viewWidth = window.visualViewport?.width || document.documentElement.clientWidth;
  const viewHeight = window.visualViewport?.height || document.documentElement.clientHeight;
  const gap = 6, edge = 8, roomBelow = viewHeight - at.bottom, fitsBelow = roomBelow >= height + gap + edge;
  const above = details.dataset.side === "top" ? at.top >= height + gap + edge || at.top > roomBelow : !fitsBelow && at.top > roomBelow;
  const left = at.left + at.width / 2 > viewWidth / 2 ? at.right - width : at.left;
  body.style.left = Math.max(edge, Math.min(left, viewWidth - width - edge)) + "px";
  body.style.top = Math.max(edge, Math.min(above ? at.top - gap - height : at.bottom + gap, viewHeight - height - edge)) + "px";
  body.classList.add("placed");
}
// Popovers are positioned against the viewport so scrolling panels never clip them.
const popoverSizes = new ResizeObserver(entries => {
  for (const entry of entries) {
    const details = entry.target.parentElement;
    if (details?.open && details.isConnected) placePopover(details);
    else popoverSizes.unobserve(entry.target);
  }
});
document.addEventListener("toggle", e => {
  const details = e.target;
  if (!details.matches?.("details.popover")) return;
  const body = details.querySelector(":scope > .popover-body");
  body?.classList.remove("placed");
  if (!details.open) {
    if (body) popoverSizes.unobserve(body);
    return;
  }
  for (const other of openPopovers()) if (other !== details) other.open = false;
  if (body) popoverSizes.observe(body);
  setTimeout(() => placePopover(details));
}, true);
function dismissPopovers(e) {
  for (const details of openPopovers()) if (!details.contains(e.target)) details.open = false;
}
document.addEventListener("pointerdown", dismissPopovers);
document.addEventListener("wheel", dismissPopovers, {passive:true, capture:true});
document.addEventListener("touchmove", dismissPopovers, {passive:true, capture:true});
window.addEventListener("resize", () => { for (const details of openPopovers()) placePopover(details); });
window.addEventListener("keydown",e => {
  if (e.key !== "Escape" || e.defaultPrevented || e.isComposing) return;
  const popover = openPopovers()[0];
  if (popover) { popover.open = false; popover.querySelector("summary")?.focus(); return; }
  if (el("chat").classList.contains("menu-open")) { menu(false); return; }
  if (document.querySelector("dialog[open]")) return;
  if (page === "text" && el("search-panel").open) { el("search-panel").open = false; el("draft").focus(); return; }
  if (page !== "settings" && page !== "friends") return;
  const field = e.target.closest?.("select, textarea, input:not([type=checkbox], [type=radio], [type=range], [type=file])");
  if (field) field.blur();
  else closePage();
});
el("page-close").onclick = closePage;
el("notice").onclick = () => status("");
el("search-toggle").onclick = () => {
  const panel = el("search-panel");
  panel.open = !panel.open;
  if (panel.open) el("query").focus();
};
el("search-panel").addEventListener("toggle", () => el("search-toggle").setAttribute("aria-expanded", String(el("search-panel").open)));
el("profile-file").onchange = () => {
  const file = el("profile-file").files[0];
  el("profile-file-hint").textContent = file ? file.name + " · se aplica al guardar." : photoHint;
  if (!file) return;
  el("remove-avatar").hidden=false;
  const url = URL.createObjectURL(file), image = new Image();
  image.alt = "";
  image.onload = image.onerror = () => URL.revokeObjectURL(url);
  el("profile-preview").querySelector("img")?.remove();
  el("profile-preview").append(image);
  image.src = url;
};
el("open-devices").onclick = () => {
  el("quality-panel").open = false;
  el("audio-tab").click();
  showPage("settings");
};
el("friends-nav").onclick = () => showPage("friends");
for(const tab of document.querySelectorAll("[data-pane]")) tab.onclick=()=>{
  for(const other of document.querySelectorAll("[data-pane]")){
    el(other.dataset.pane).hidden=other!==tab;
    other.setAttribute("aria-pressed",String(other===tab));
  }
  PrivateChatCalls.stopMicTest();
  if(tab.id==="audio-tab") PrivateChatCalls.devices(true);
  if(tab.id==="channels-tab" && ready) { el("list-members").click(); ChatRoles.refresh(); }
  if(tab.id==="roles-tab" && ready) ChatRoles.refresh();
};
ChatRoles.init();
el("profile-nav").onclick=()=>{el("profile-tab").click();showPage("settings");};
el("settings-nav").onclick=()=>showPage("settings");
el("add-friend").onsubmit = e => {
  e.preventDefault(); sendCommand({type:"set_friend",username:el("friend-name").value.trim(),added:true});
};
el("enter-voice").onclick = () => {
  const r = rooms.get(voiceRoom);
  if (ready && r?.voice_channel) PrivateChatCalls.join(r.id,r.name,rpc,status);
};

function row(message) {
  const li = document.createElement("li");
  li.message=message;
  li.dataset.messageId = message.id;
  if (message.reply_to) li.dataset.replyTo = message.reply_to;
  const user = document.createElement("strong");
  const stamp = document.createElement("time");
  const body = document.createElement("div"); body.className="rich-message";
  user.textContent = message.username;
  stamp.textContent = time.format(message.sent_ms);
  stamp.title = new Date(message.sent_ms).toLocaleString();
  body.textContent = message.body;
  const icon = document.createElement("span");
  icon.className = "message-avatar"; icon.setAttribute("aria-hidden","true");
  icon.textContent = [...message.username].slice(0,2).join("").toUpperCase();
  icon.classList.add("tint-" + (message.author_id % 4));
  li.append(icon, user, stamp, body);
  ChatTools.decorate(li, body, message);
  return li;
}

const historyView=messageHistory(el('scroll'),el('messages'),row,regroup);
function renderRoom() {
  PrivateChatCalls.available(ready);
  const r = rooms.get(selected);

  historyView.reset(r);
  el("older").hidden = !r?.more;
  el("older").disabled = !ready || r?.loading;
  el("empty").textContent = r?.messages.size ? "" : (r?.loading ? "Cargando mensajes…" : "Todavía no hay mensajes.");
  el("send").disabled = !ready || !r;
  el("draft").disabled = !r;
  ChatRoles.applyActiveRoomPermissions();
  regroup();
}

// Consecutive messages from one author within five minutes share a header.
function regroup() {
  const messages = rooms.get(selected)?.messages;
  let previous, lastRead;
  const r = rooms.get(selected);
  for (const li of el("messages").children) {
    const m = messages?.get(Number(li.dataset.messageId));
    li.classList.toggle("cont", Boolean(m && previous && !m.reply_to && previous.author_id === m.author_id && m.sent_ms - previous.sent_ms < 300000));
    if (r?.private_chat && m?.author_id === account && m.id <= r.peer_read) lastRead = li;
    previous = m;
  }
  const receipt = el('messages').querySelector('.read-receipt');
  if (receipt?.parentElement !== lastRead) receipt?.remove();
  if (lastRead && !lastRead.querySelector('.read-receipt')) {
    const tag = document.createElement('small'); tag.className='read-receipt'; tag.textContent='Leído'; lastRead.append(tag);
  }
}

function readVisible() {
  // Coalesce a burst of messages into one durable read receipt.
  if (readTimer) return;
  readTimer = setTimeout(() => {
    readTimer = undefined;
    markCurrentRead();
  }, 250);
}

function markCurrentRead() {
  const r = rooms.get(selected);
  const scroll = el("scroll");
  if (!ready || r?.recoverAfter!=null || page !== "text" || !document.hasFocus() || !r?.loaded || scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight > 60) return;
  if (r.latest > Math.max(r.last_read, r.readRequested) && r.messages.has(r.latest)) {
    r.readRequested = r.latest;
    sendCommand({ type: "read", room: r.id, through: r.latest });
  }
}

function loadPage(r, before = null) {
  if (!ready || r.loading) return;
  r.loading = true;
  if (selected === r.id) el("older").disabled = true;
  const attempt = session;
  rpc({ type: "history", room: r.id, before, after: before === null ? r.recoverAfter : undefined }).catch(error => {
    if (attempt !== session) return;
    r.loading = false;
    if (selected === r.id) {
      el("older").disabled = !ready;
      el("empty").textContent = r.messages.size ? "" : "Todavía no hay mensajes.";
    }
    status(String(error));
  });
}

function openRoom(id, preserveDraft=false) {
  if (selected !== undefined) {
    drafts.set(selected, el("draft").value);
    rooms.get(selected)?.button.setAttribute("aria-current", "false");
  }
  ChatTools.switchRoom(id,preserveDraft);
  selected = id;
  showPage("text");
  const r = rooms.get(id);
  r?.button.setAttribute("aria-current", "true");
  el("draft").value = drafts.get(id) || "";
  if (r && (!r.loaded || r.recoverAfter!=null)) loadPage(r);
  renderRoom();
  el("scroll").scrollTop = el("scroll").scrollHeight;
  readVisible();
}

function receive(event, attempt) {
  if (attempt !== session) return;
  if (event.type === "session_expired" || event.type === "logged_out" || (loggingOut && event.type === "disconnected")) {
    const detail = event.type === "session_expired" ? "La sesión venció. Ingresá tu contraseña para volver a entrar."
      : event.type === "disconnected" ? "Sesión cerrada en este dispositivo. No se pudo confirmar el cierre en el servidor." : "";
    exitProfile(true,detail).catch(e=>{el("login-status").textContent=String(e);});
    return;
  }
  if (loggingOut) return;
  if (ChatRoles.receive(event)) return;
  if (ChatAssets.receive(event)) return;
  if (PrivateChatCalls.receive(event) || ChatTools.receive(event)) return;
  if (event.type === "my_rank") {
    rank=event.rank;
    ChatRoles.setPermissions(undefined, rank);
    for(const r of rooms.values()) if(r.voice_channel) voiceDirectory.render(r);
    return;
  }
  if (event.type === "friends_changed") { el("friend-name").value = ""; sendCommand({type:"friends"}); return; }
  if (event.type === "friends") { drawFriends(event.friends); return; }
  if (event.type === "avatar") {
    if (photos.has(event.id)) {
      if (event.png) {
        photos.delete(event.id);
        photos.set(event.id,"data:image/png;base64,"+event.png);
        for(const node of document.querySelectorAll("[data-photo]"))
          if(node.dataset.photo===event.id && node.classList.contains("avatar")) avatar(node,node.textContent,"photo:"+event.id);
      } else {
        photos.delete(event.id);
      }
    }
    return;
  }
  if (event.type === "profile_saved") { profile(event.profile); status("Perfil guardado."); return; }
  if (event.type === "room_added") {
    const r = event.info;
    if (!rooms.has(r.id)) { rooms.set(r.id, {...r, messages:new Map(), readRequested:0}); buildRoomList(); }
    if (event.select) r.voice_channel ? selectVoice(r.id) : openRoom(r.id);
    else showPage(page);
    return;
  }
  if (event.type === "ready") {
    const cached=account===event.account && !el("chat").hidden ? new Map(rooms) : new Map();
    account = event.account;
    if (event.token && credentials) {
      const resumed = credentials.token === event.token;
      credentials = {address:new URL(credentials.address).href,username:event.username,password:"",token:event.token,
        revision:resumed ? credentials.revision : crypto.randomUUID()};
      el("password").value = "";
      if (!resumed) {
        const profileSession = credentials;
        savingProfile = savingProfile.then(()=>Profiles.save(profileSession)).catch(()=>{
          if (credentials === profileSession) status("Perfil conectado. No se pudo guardar la sesión en este dispositivo.");
        });
      }
    }
    rank=event.rank || 0;
    ChatRoles.setPermissions(event.permissions, rank);
    ready = true;
    ChatAssets.connect();
    retryDelay = 1000;
    photos.clear(); rooms.clear();
    for (const info of event.rooms){
      const previous=cached.get(info.id);
      const r=info.history_revision != null && previous?.history_revision===info.history_revision ? previous : undefined;
      rooms.set(info.id,Object.assign(r || {messages:new Map()},info,{readRequested:0,loading:false,recoverTo:info.latest}));
      if(r?.recoverAfter>=info.latest) delete r.recoverAfter;
    }
    buildRoomList();
    for (const [id, count] of event.active_calls || []) {
      if (rooms.has(id)) callCount(rooms.get(id), count);
    }
    el("login").hidden = true;
    el("chat").hidden = false;
    el("identity").textContent = event.username;
    el("connection").textContent = "Conectado";
    el("connection").dataset.state = "on";
    status("");
    const previousPage = page;
    profile(event.profile); sendCommand({type:"friends"});
    openRoom(rooms.has(selected) && !rooms.get(selected).voice_channel ? selected : event.rooms.find(r=>!r.voice_channel)?.id,cached.has(selected) && rooms.has(selected));
    if (previousPage !== "text" && (previousPage !== "voice" || rooms.has(voiceRoom))) showPage(previousPage);
    PrivateChatCalls.resume(rooms);
    for (const cmd of pending.values()) sendCommand(cmd);
    return;
  }
  if (event.type === "error") {
    if (ready) {
      const failed = pending.get(event.request_id);
      if (failed) {
        pending.delete(event.request_id);
        const current = failed.room === selected ? el("draft").value : drafts.get(failed.room);
        const restored = current ? failed.body + "\n" + current : failed.body;
        drafts.set(failed.room, restored);
        if (failed.room === selected) el("draft").value = restored;
      }
      if (event.room && rooms.has(event.room)) {
        const r = rooms.get(event.room);
        r.loading = false;
        r.readRequested = r.last_read;
        if (selected === r.id) renderRoom();
      }
      status(event.detail);
    }
    else if (event.retry && credentials && !el("chat").hidden) {
      // The server is busy or briefly unavailable. Keep the session; the retry follows the disconnect.
      el("connection").textContent = "Reconectando…";
      el("connection").dataset.state = "off";
    }
    else {
      PrivateChatCalls.disconnect();
      el("login-status").textContent = event.detail;
      credentials = undefined;
      el("chat").hidden = true;
      el("login").hidden = false;
      setLoginBusy(false);
      pending.clear(); drafts.clear(); selected = undefined;
      el("draft").value = "";
    }
    return;
  }
  if (event.type === "disconnected") {
    ChatRoles.disconnect(); ChatAssets.disconnect(); ChatTools.disconnect(true);
    for(const r of rooms.values())if(r.loaded)r.recoverAfter??=r.latest;
    voiceDirectory.reset();
    for (const r of rooms.values()) if (r.voice_channel) {
      r.people=[]; callCount(r,0); voiceDirectory.render(r);
    }
    PrivateChatCalls.disconnect(true);
    ready = false;
    el("connection").textContent = "Reconectando…";
    el("connection").dataset.state = "off";
    el("send").disabled = true;
    if (!el("chat").hidden && credentials) scheduleRetry();
    else {
      setLoginBusy(false);
      if (!el("login-status").textContent) el("login-status").textContent = "Se cerró la conexión.";
    }
    return;
  }
  const r = rooms.get(event.room ?? event.message?.room);
  if (!r) return;
  if (event.type === "call_presence") {
    if(event.revision && event.revision <= (r.presenceRevision || 0)) return;
    r.presenceRevision = event.revision;
    r.people = event.people || [];
    callCount(r,event.count);
    voiceDirectory.render(r);
  }
  if (event.type === "message") {
    const m = event.message;
    pending.delete(m.request_id);
    if (m.author_id !== account && m.id > r.latest) ChatTools.notify(r,m);
    if (m.id > r.latest) {
      r.latest = m.id;
      if (m.author_id !== account && m.id > r.last_read) r.unread++;
    }
    if (r.loaded || r.loading) {
      const fresh = !r.messages.has(m.id);
      r.messages.set(m.id, m);
      // Keep only the recent page of inactive conversations. Earlier pages can
      // be fetched again from the same cursor when the user opens the channel.
      if (r.id !== selected && r.messages.size > 50) {
        const ids = Array.from(r.messages.keys()).sort((a, b) => b - a);
        for (const id of ids.slice(50)) r.messages.delete(id);
        r.more = true;
      }
      if (r.id === selected && fresh) {
        const box = el("scroll");
        const follow = box.scrollHeight - box.scrollTop - box.clientHeight < 60;
        if (m.id < r.latest) renderRoom();
        else historyView.insert(r,m);
        el("empty").textContent = "";
        if (follow) box.scrollTop = box.scrollHeight;
        readVisible();
      }
    }
    updateBadge(r);
  }
  if (event.type === "history") {
    if(event.after!=null && event.after!==r.recoverAfter)return;
    for (const m of event.messages) if(!r.messages.has(m.id)) r.messages.set(m.id, m);
    r.loaded=true;r.loading=false;
    if(event.after!=null){
      const last=event.messages.at(-1)?.id;
      if(event.messages.length===50 && last>event.after && last<r.recoverTo){r.recoverAfter=last;if(r.id===selected)loadPage(r);}
      else delete r.recoverAfter;
    }else r.more=event.messages.length===50;
    if (r.id === selected) {
      const box = el("scroll");
      const distanceFromBottom = box.scrollHeight - box.scrollTop;
      const follow=distanceFromBottom-box.clientHeight<60;
      renderRoom();
      if(event.before)box.scrollTop=box.scrollHeight-distanceFromBottom;
      else if(event.after==null || follow)box.scrollTop=box.scrollHeight;
      historyView.draw();
      readVisible();
    }
  }
  if (event.type === "peer_read" && r.private_chat && event.account !== account && event.through > (r.peer_read || 0)) {
    r.peer_read = event.through;
    if (selected === r.id) regroup();
  }
  if (event.type === "read" && event.through > r.last_read) {
    r.last_read = event.through;
    r.unread = event.unread;
    updateBadge(r);
  }
}

function setLoginBusy(busy) {
  loginBusy = busy;
  for (const button of el("access").querySelectorAll("button")) button.disabled = busy;
}

function scheduleRetry() {
  clearTimeout(retryTimer);
  retryTimer = setTimeout(() => start(false), retryDelay);
  retryDelay = Math.min(retryDelay * 2, 15000);
}

async function start(register) {
  if (!credentials) return;
  const attempt = ++session;
  const events = new Channel();
  events.onmessage = event => receive(event, attempt);
  try {
    const {address,username,password,token} = credentials;
    await invoke("connect", {address,username,password,token:token || null,register,events});
  } catch (err) {
    if (attempt !== session) return;
    if (!el("chat").hidden) scheduleRetry();
    else { setLoginBusy(false); el("login-status").textContent = String(err); }
  }
}

el("address").value = localStorage.getItem("server") || el("address").value;
async function renderProfiles() {
  const section = el("saved-profiles"), list = section.querySelector("div");
  const records = await Profiles.list();
  list.replaceChildren(); section.hidden = !records.length;
  for (const record of records) {
    const button = document.createElement("button"), name = document.createElement("strong"), server = document.createElement("small");
    button.type = "button"; button.disabled = loginBusy; name.textContent = record.username;
    server.textContent = record.address + (record.cipher ? "" : " · Iniciar sesión");
    button.append(name,server);
    button.onclick = async () => {
      setLoginBusy(true);
      el("address").value = record.address; el("username").value = record.username; el("password").value = "";
      el("login-status").textContent = "";
      try {
        const token = await Profiles.token(record);
        if (token) {
          credentials = {address:record.address, username:record.username,password:"",revision:record.revision,token};
          await start(false);
        } else { setLoginBusy(false); el("password").focus(); }
      } catch {
        setLoginBusy(false); el("login-status").textContent = "Ingresá tu contraseña para renovar este perfil."; el("password").focus();
      }
    };
    list.append(button);
  }
}
renderProfiles().catch(()=>{el("login-status").textContent="El almacenamiento de perfiles no está disponible.";});
el("access").onsubmit = event => {
  event.preventDefault();
  credentials = { address: el("address").value.trim(), username: el("username").value.trim(), password: el("password").value };
  localStorage.setItem("server", credentials.address);
  el("login-status").textContent = "";
  setLoginBusy(true);
  start(event.submitter?.value === "register");
};
el("switch-profile").onclick = () => exitProfile(false).catch(e=>status(String(e)));
el("logout").onclick = async () => {
  if (loggingOut) return;
  if (ready && credentials?.token) {
    loggingOut = true; el("switch-profile").disabled = true; el("logout").disabled = true;
    const logoutSession = session;
    clearTimeout(logoutTimer);
    logoutTimer = setTimeout(() => {
      if (loggingOut && session === logoutSession) {
        exitProfile(true, "Sesión cerrada en este dispositivo. No se pudo confirmar el cierre en el servidor.")
          .catch(e => { el("login-status").textContent = String(e); });
      }
    }, 5000);
    try { await rpc({type:"logout"}); return; } catch {}
    clearTimeout(logoutTimer);
    logoutTimer = undefined;
  }
  await exitProfile(true, ready ? "" : "Sesión cerrada en este dispositivo.");
};
async function exitProfile(forget,detail="") {
  const previous = credentials;
  clearTimeout(logoutTimer); logoutTimer = undefined;
  clearTimeout(readTimer); readTimer = undefined;
  voiceDirectory.reset();
  PrivateChatCalls.disconnect();
  ChatRoles.disconnect(); ChatAssets.disconnect(); ChatTools.disconnect();
  ++session;
  clearTimeout(retryTimer);
  credentials = undefined; ready = false; selected = undefined;
  photos.clear();
  rooms.clear(); drafts.clear(); pending.clear(); page="text"; voiceRoom=undefined; drawFriends([]); el("friend-name").value="";
  loggingOut = false;
  el("switch-profile").disabled = false; el("logout").disabled = false;
  try { await invoke("disconnect"); } catch {}
  el("chat").hidden = true; el("login").hidden = false;
  el("password").value = ""; el("draft").value = ""; el("login-status").textContent = detail;
  await savingProfile;
  try {
    if (forget && previous?.revision) await Profiles.forget(previous);
    await renderProfiles();
  } finally {setLoginBusy(false);}
  if (previous) {el("username").value=previous.username; el("address").value=previous.address;}
  if (detail) el("password").focus();
}
el("older").onclick = () => {
  const r = rooms.get(selected);
  if (r?.messages.size) loadPage(r, Array.from(r.messages.keys()).reduce((a, b) => Math.min(a, b)));
};
el("composer").onsubmit = async event => {
  event.preventDefault();
  const body = el("draft").value.trim();
  if (!ready) return;
  if (await ChatTools.submit(body)) return;
  if (!body) return;
  const cmd = { type: "send", room: selected, request_id: crypto.randomUUID(), body, reply_to:ChatTools.replyTo() };
  pending.set(cmd.request_id, cmd);
  try {
    await rpc(cmd);
    if (selected === cmd.room && el("draft").value.trim() === body) { el("draft").value = ""; ChatTools.reset(); }
  } catch (err) { pending.delete(cmd.request_id); status(String(err)); }
};
el("draft").onkeydown = e => {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); el("composer").requestSubmit(); }
};
window.addEventListener("focus", readVisible);
el("scroll").addEventListener("scroll", readVisible);
el("call-panel").addEventListener("callfloat", () => {
  // A floated call leaves its room page, so closing Settings must not return there.
  if (backPage === "voice") backPage = "text";
  if (page === "voice") showPage(rooms.has(selected) ? "text" : "friends");
});
PrivateChatCalls.configure(rpc, status, () => [...rooms.values()].filter(r=>r.voice_channel), selectVoice);
el("join-call").onclick = () => {
  const room = rooms.get(selected);
  if (ready && room?.private_chat) sendCommand({type:"dial", username:room.name});

};
