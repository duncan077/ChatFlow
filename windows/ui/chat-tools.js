"use strict";
const ChatTools = (() => {
  const get = (id) => document.getElementById(id);
  const waiting = new Map(),
    previews = new Map();
  let reply,
    editing,
    lastBatch,
    sticker,
    typingTimer,
    lastTyped = 0,
    busy = false,
    cursor,
    query,
    searchResults = [];
  function button(label, click) {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "link";
    b.textContent = label;
    b.onclick = click;
    return b;
  }
  function icon(name) {
    const ns = "http://www.w3.org/2000/svg",
      svg = document.createElementNS(ns, "svg"),
      use = document.createElementNS(ns, "use");
    svg.setAttribute("class", "icon");
    svg.setAttribute("aria-hidden", "true");
    use.setAttribute("href", "#i-" + name);
    svg.append(use);
    return svg;
  }
  function startReply(m) {
    editing = undefined;
    reply = m;
    context();
    get("draft").focus();
  }
  function context() {
    const name = sticker ? "Sticker · "+sticker.name : Array.from(get("attachment").files,f=>f.name).join(", ");
    const label = [editing && "Editando el mensaje", reply && "Respondiendo a " + reply.username, name]
      .filter(Boolean)
      .join(" · ");
    get("compose-context").hidden = !label;
    get("compose-context").querySelector("span").textContent = label;
  }
  const draft=get("draft"), suggestions=get("suggestions");
  let suggestTimer, selection=0, choices=[];
  function clearSuggestions(){clearTimeout(suggestTimer);suggestions.hidden=true;choices=[];draft.removeAttribute("aria-activedescendant");}
  function mentionAtCursor(){
    if(!ready || draft.selectionStart!==draft.selectionEnd)return;
    return draft.value.slice(0,draft.selectionStart).match(/(?:^|\s)([@:])([a-zA-Z0-9_-]{0,32})$/);
  }
  function acceptChoice(token){
    const m=mentionAtCursor();if(!m)return;
    const end=draft.selectionStart;
    if(draft.value.length+token.length-m[2].length>draft.maxLength)return;
    draft.setRangeText(token+" ",end-m[2].length-1,end,"end");clearSuggestions();draft.focus();draft.dispatchEvent(new Event("input",{bubbles:true}));
  }
  function chooseIndex(i){
    selection=i;
    for(const [n,b] of [...suggestions.children].entries())b.setAttribute("aria-selected",String(i===n));
    draft.setAttribute("aria-activedescendant","suggest-"+i);
  }
  function offer(tokens){
    clearSuggestions();if(!tokens.length)return;
    choices=tokens;suggestions.hidden=false;suggestions.replaceChildren(...tokens.map((t,i)=>{
      const b=button(t,()=>acceptChoice(t));b.id="suggest-"+i;b.setAttribute("role","option");
      b.onmousedown=e=>e.preventDefault();return b;
    }));chooseIndex(0);
  }
  draft.addEventListener("input",()=>{
    clearSuggestions();const m=mentionAtCursor();if(!m || document.activeElement!==draft)return;
    if(m[1]===":"){offer(ChatAssets.names(m[2]));return;}
    const room=selected;suggestTimer=setTimeout(()=>sendCommand({type:"suggest",room,prefix:m[2]}),140);
  });
  draft.addEventListener("blur",clearSuggestions);
  draft.addEventListener("keydown",e=>{
    if(suggestions.hidden || e.isComposing || e.shiftKey || !choices.length)return;
    if(e.key==="ArrowDown" || e.key==="ArrowUp")chooseIndex((selection+(e.key==="ArrowDown"?1:-1)+choices.length)%choices.length);
    else if(e.key==="Enter" || e.key==="Tab")acceptChoice(choices[selection]);
    else if(e.key==="Escape")clearSuggestions();else return;
    e.preventDefault();e.stopImmediatePropagation();
  },true);
  const closePreview = ChatComposer.init();
  function reset() {
    lastBatch=undefined;
    clearSuggestions();closePreview();
    reply = editing = sticker = undefined;
    get("attachment").value = "";
    context();
  }
  function request(cmd, key) {
    if (waiting.has(key)) return Promise.reject(new Error("Transferencia en curso."));
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => end(null, "La transferencia venció."), 20000);
      function end(value, error) {
        clearTimeout(timer);
        waiting.delete(key);
        if (error) reject(new Error(error));
        else resolve(value);
      }
      waiting.set(key, end);
      rpc(cmd).catch((err) => end(null, String(err)));
    });
  }
  const MAX_DOWNLOAD_BYTES = 55 * 1024 * 1024;
  const imageMimes = { png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", webp: "image/webp", gif: "image/gif" };
  const mediaUrls = new Map();
  function parseArray(raw) {
    if (!raw) return [];
    try {
      const value = JSON.parse(raw);
      return Array.isArray(value) ? value : [];
    } catch {
      return [];
    }
  }
  function revokeMedia(node) {
    if (!mediaUrls.size) return;
    if (mediaUrls.has(node) && !node.isConnected) {
      const url = mediaUrls.get(node);
      mediaUrls.delete(node);
      URL.revokeObjectURL(url);
      return;
    }
    if (node.querySelectorAll) {
      for (const el of node.querySelectorAll("video,img")) {
        const url = mediaUrls.get(el);
        if (url && !el.isConnected) {
          mediaUrls.delete(el);
          URL.revokeObjectURL(url);
        }
      }
    }
  }
  const mediaCleanupObserver = new MutationObserver((records) => {
    if (!mediaUrls.size) return;
    for (const record of records)
      for (const node of record.removedNodes)
        if (node.nodeType === 1) revokeMedia(node);
  });
  for (const id of ["messages", "results"]) {
    const root = get(id);
    if (root) mediaCleanupObserver.observe(root, { childList: true, subtree: true });
  }
  async function download(m, previewImage) {
    if (!Number.isFinite(m.filesize) || m.filesize < 0 || m.filesize > MAX_DOWNLOAD_BYTES) {
      status("El adjunto supera el límite permitido.");
      return;
    }
    if (previewImage) {
      if (previewImage.disabled) return;
      previewImage.disabled = true;
    }
    const chunks = [];
    let offset = 0;
    try {
      do {
        const data = await request({ type: "download", room: m.room, message: m.id, position:m.position || 0, offset }, "file:" + m.id + ":" + (m.position || 0));
        if (offset !== data.offset || m.filesize !== data.size) throw new Error("El adjunto cambió.");
        if (data.size > MAX_DOWNLOAD_BYTES) throw new Error("El adjunto supera el límite permitido.");
        const bytes = Uint8Array.from(atob(data.chunk), (c) => c.charCodeAt(0));
        if (!bytes.length && offset < data.size) throw new Error("Archivo incompleto.");
        if (offset + bytes.length > MAX_DOWNLOAD_BYTES) throw new Error("El adjunto supera el límite permitido.");
        chunks.push(bytes);
        offset += bytes.length;
      } while (offset < m.filesize);
      if (previewImage) {
        if (!previewImage.isConnected) return;
        const type = m.filename.split(".").at(-1).toLowerCase();
        const videoType = {mp4:"video/mp4",webm:"video/webm",ogv:"video/ogg"}[type];
        const blob = new Blob(chunks, {type:videoType || imageMimes[type] || "application/octet-stream"});
        if(videoType) {
          const video=document.createElement("video");
          video.controls=true;video.playsInline=true;video.preload="metadata";
          const url=URL.createObjectURL(blob);video.src=url;
          mediaUrls.set(video, url);
          previewImage.replaceWith(video);
          return;
        }
        const url=URL.createObjectURL(blob);
        const img = new Image();
        img.alt = m.filename;
        mediaUrls.set(img, url);
        img.onload = img.onerror = () => {
          if (mediaUrls.delete(img)) URL.revokeObjectURL(url);
        };
        img.src = url;
        previewImage.replaceWith(img);
        return;
      }
      const url = URL.createObjectURL(new Blob(chunks, { type: "application/octet-stream" }));
      const a = document.createElement("a");
      a.href = url;
      a.download = m.filename;
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 30000);
    } catch (err) {
      if (previewImage) previewImage.disabled = false;
      status(err.message);
    }
  }
  function showPreview(box,preview) {
    box.replaceChildren();
    if(!preview){box.textContent="Vista previa no disponible";return;}
    if(/^https:\/\/i\.ytimg\.com\/vi\/[a-zA-Z0-9_-]{11}\/hqdefault\.jpg$/.test(preview.thumbnail || "")){
      const img=new Image();img.alt="Miniatura de YouTube";img.referrerPolicy="no-referrer";img.loading="lazy";img.src=preview.thumbnail;box.append(img);
    }
    box.append([preview.site,preview.title,preview.description].filter(Boolean).join(" · "));
  }
  function decorate(li, body, m) {
    if (m.deleted) {
      body.textContent = "Mensaje eliminado";
      return;
    }
    if (m.reply_to) {
      const parent = rooms.get(m.room)?.messages.get(m.reply_to);
      const quote = document.createElement("blockquote");
      quote.textContent =
        parent && !parent.deleted
          ? parent.username + " · " + (parent.body || parent.filename || "").slice(0, 140)
          : "Respuesta al mensaje #" + m.reply_to;
      quote.append(button("Ver original",()=>viewContext(m.room,m.reply_to)));
      li.insertBefore(quote, body);
    }
    body.classList.add("rich-message");
    ChatComposer.render(body, m.body);
    const url=body.querySelector('a[href^="https://" i]')?.getAttribute("href");
    if(url) {
      let host;
      try {
        const parsed = new URL(url);
        if (parsed.protocol === "https:") host = parsed.hostname;
      } catch {}
      if (host) {
        const box=document.createElement("div");
        box.className="url-preview";box.dataset.url=url;box.dataset.message=m.id;
        const cached=previews.get(url);
        if(previews.has(url)) showPreview(box,cached);
        else box.append(button("Vista previa de "+host,()=>{
          box.textContent="Cargando vista previa…"; sendCommand({type:"preview",room:m.room,message:m.id,url});
        }));
        li.append(box);
      }
    }
    if (m.edited) {
      const mark = document.createElement("small");
      mark.className = "edited";
      mark.textContent = "editado";
      body.append(mark);
    }
    if (m.filename) {
      const files=[[m.filename,m.filesize],...parseArray(m.extra_files).filter(f=>Array.isArray(f) && typeof f[0]==="string" && Number.isFinite(f[1]))];
      files.forEach(([filename,filesize],position)=>{
        const file={room:m.room,id:m.id,filename,filesize,position};
        li.append(button("Descargar "+filename+" ("+Math.ceil(filesize/1024)+" KiB)",()=>download(file)));
        if (m.sticker) li.append(ChatAssets.sticker(m));
        else if (/\.(?:png|jpe?g|webp|gif|mp4|webm|ogv)$/i.test(filename)) {
          const view=button(/\.(mp4|webm|ogv)$/i.test(filename)?"Ver video":"Ver imagen",()=>download(file,view));
          li.append(view);
        }
      });
    }
    const reactions = parseArray(m.reactions).filter((pair) => Array.isArray(pair) && pair.length >= 2);
    const action = (emoji, enabled) =>
      sendCommand({ type: "react", room: m.room, message: m.id, emoji, enabled });
    for (const emoji of new Set(reactions.map((pair) => pair[1]))) {
      const own = reactions.some(([id, e]) => e === emoji && id === account);
      const b = button(emoji + " " + reactions.filter((pair) => pair[1] === emoji).length, () =>
        action(emoji, !own),
      );
      const image=ChatAssets.emoji(emoji);if(image)b.replaceChildren(image," "+reactions.filter(pair=>pair[1]===emoji).length);
      b.setAttribute("aria-pressed", String(own));
      li.append(b);
    }
    // Hover tools: a direct reply plus a menu that is only built while open.
    const tools = document.createElement("div"),
      quick = document.createElement("button"),
      menu = document.createElement("details"),
      summary = document.createElement("summary"),
      items = document.createElement("div");
    tools.className = "message-tools";
    quick.type = "button";
    quick.className = "icon-button";
    quick.title = "Responder";
    quick.setAttribute("aria-label", "Responder a " + m.username);
    quick.append(icon("reply"));
    quick.onclick = () => startReply(m);
    summary.className = "icon-button";
    summary.title = "Acciones";
    summary.setAttribute("aria-label", "Acciones del mensaje de " + m.username);
    summary.append(icon("more"));
    menu.className = "message-actions popover";
    items.className = "popover-body menu";
    menu.append(summary, items);
    menu.ontoggle = () => {
      if (menu.open && !items.childElementCount) populateActions(menu, items, m, action, reactions);
      else if (!menu.open) items.replaceChildren();
    };
    tools.append(quick, menu);
    li.append(tools);
  }

  function populateActions(menu, items, m, action, reactions) {
    const item = (label, run) =>
      button(label, () => {
        menu.open = false;
        run();
      });
    const roomObj = rooms.get(m.room);
    if (ChatRoles.roomHas(roomObj, ChatRoles.P.ADD_REACTIONS)) {
      const emojis = document.createElement("div");
      emojis.className = "emoji-row";
      for (const emoji of ["👍", "❤️", "😂", "🎉", "👀", "👎"])
        emojis.append(
          item(emoji, () => action(emoji, !reactions.some(([id, e]) => id === account && e === emoji))),
        );
      if(ChatAssets.hasEmoji()) emojis.append(item("Más…",()=>ChatAssets.pick(token=>action(token,!reactions.some(([id,e])=>id===account && e===token)))));
      items.append(emojis);
    }
    if (ChatRoles.roomHas(roomObj, ChatRoles.P.SEND_MESSAGES)) {
      items.append(item("Responder", () => startReply(m)));
    }
    if (m.author_id === account && ChatRoles.roomHas(roomObj, ChatRoles.P.SEND_MESSAGES)) {
      items.append(
        item("Editar", () => {
          reset();
          editing = m;
          get("draft").value = m.body;
          context();
          get("draft").focus();
        }),
      );
    }
    if (m.author_id === account || (!roomObj?.private_chat && (rank > 0 || ChatRoles.has(ChatRoles.P.MODERATE_MESSAGES)))) {
      const remove = item("Eliminar", () => {
        if (confirm("¿Eliminar este mensaje?")) sendCommand({ type: "delete", room: m.room, message: m.id });
      });
      remove.dataset.tone = "danger";
      items.append(remove);
    }
  }
  function notifyKey(id) {
    return "alerts/" + JSON.stringify([get("address").value, account, id]);
  }
  function notify(r, m) {
    if (page === "text" && r.id === selected && document.hasFocus()) return;
    const mode = localStorage.getItem(notifyKey(r.id)) || "all";
    const mentioned = m.body
      .toLowerCase()
      .match(/@[\w-]+/g)
      ?.includes("@" + get("identity").textContent.toLowerCase());
    if (mode === "none" || (mode === "mentions" && !mentioned)) return;
    if (window.Notification?.permission === "granted") {
      const n = new Notification(r.name, {
        body: m.username + " · " + (m.body || m.filename),
        tag: "privatechat-" + r.id,
      });
      n.onclick = () => {
        window.focus();
        if (rooms.has(r.id)) openRoom(r.id);
      };
    }
  }
  function viewContext(room,id) {
    if(room!==selected)openRoom(room);
    query=undefined;searchResults=[];
    get("search-panel").open=true;
    sendCommand({type:"around",room,message:id});
  }
  function showResults() {
    get("results").replaceChildren(...searchResults.map(m=>{
      const item=document.createElement("li");item.textContent=m.username+" · "+m.body;
      item.append(button("Ver en "+(rooms.get(m.room)?.name || "conversación"),()=>viewContext(m.room,m.id)));return item;
    }));
    get("search-status").textContent = searchResults.length
      ? searchResults.length + " resultados"
      : "Sin resultados";
  }
  let currentVersion = window.PrivateChatVersion || "0.1.0";
  function receive(e) {
    if(e.type==="suggestions"){const m=mentionAtCursor();if(e.room===selected && m?.[1]==="@" && e.prefix===m[2] && document.activeElement===draft)offer(e.names.map(n=>"@"+n));return true;}
    if (e.type === "preview") {
      if (previews.size >= 300) previews.delete(previews.keys().next().value);
      previews.set(e.url,e.preview);
      for (const box of document.querySelectorAll(".url-preview"))
        if (box.dataset.url === e.url) showPreview(box,e.preview);
      return true;
    }
    if (e.type === "release") {
      const p = get("release-info");
      p.replaceChildren();
      if (!/^\d+\.\d+\.\d+$/.test(e.info?.version || "") || !/^https:\/\//i.test(e.info?.url || "")) {
        p.textContent = "La publicación del servidor es inválida.";
        return true;
      }
      const local=currentVersion.split(".").map(Number);
      const diff=e.info.version.split(".").map((n,i)=>Number(n)-local[i]).find(n=>n!==0);
      if (!(diff>0)) {
        p.textContent = "Ya tenés la versión disponible.";
        return true;
      }
      const link = document.createElement("a");
      link.href = e.info.url;
      link.rel = "noopener noreferrer";
      link.target = "_blank";
      link.textContent = "Descargar " + e.info.version;
      p.append(link, document.createTextNode(" " + (e.info.notes || "")));
      return true;
    }
    if(e.type==="room_settings"){
      const r=rooms.get(e.room);if(r){
        Object.assign(r,{description:e.description,audio_enabled:e.audio_enabled,video_enabled:e.video_enabled});
        if(Number(get("managed-channel").value)===r.id)roomSettings();
        PrivateChatCalls.mediaPermissions(r);showPage(page);
      }
      return true;
    }
    if (e.type === "admin_done") {
      status(e.detail);
      return true;
    }
    if (["room_renamed", "room_archived", "room_removed"].includes(e.type)) {
      const r = rooms.get(e.room);
      if (r) {
        if (e.type === "room_renamed") r.name = e.name;
        else rooms.delete(r.id);
        buildRoomList();
        if (page === "voice" && !rooms.has(voiceRoom)) {
          openRoom(selected);
        } else if (selected === r.id && !rooms.has(selected)) {
          const previousPage=page;
          openRoom([...rooms.values()].find(room=>!room.voice_channel)?.id);
          if(previousPage !== "text") showPage(previousPage);
        } else showPage(page);
      }
      return true;
    }
    if (e.type === "members") {
      const managed = Number(get("managed-channel").value);
      if (e.room !== managed) return true;
      const selfName = get("identity").textContent;
      const selfEntry = e.members.find(([username]) => username === selfName);
      if (selfEntry) {
        rank = selfEntry[3];
        ChatRoles.setPermissions(undefined, rank);
      }
      get("member-list").replaceChildren(
        ...e.members.map(([username, name, photo, level]) => {
          const li = document.createElement("li"),
            face = document.createElement("span"),
            label = document.createElement("span"),
            title = document.createElement("strong"),
            detail = document.createElement("small");
          face.className = "avatar";
          avatar(face, name || username, photo);
          label.className = "friend-label";
          title.textContent = name || username;
          detail.textContent = "@" + username + " · " + ["Miembro", "Moderador", "Administrador", "Propietario"][level];
          label.append(title, detail);
          li.append(face, label);
          if (username !== selfName) {
            li.append(button("Chat", () => sendCommand({ type: "private_chat", username })));
            if (rank > level && !rooms.get(managed)?.private_chat) {
              li.append(
                button("Expulsar", () => {
                  if (confirm("¿Expulsar a " + username + " de este canal?"))
                    sendCommand({ type: "move_member", room: managed, username });
                }),
              );
              const dest = document.createElement("select");
              dest.setAttribute("aria-label", "Canal de destino para " + username);
              for (const r of rooms.values())
                if (r.id !== managed && !r.private_chat) dest.add(new Option(r.name, r.id));
              if (dest.length)
                li.append(
                  dest,
                  button("Mover", () =>
                    sendCommand({
                      type: "move_member",
                      room: managed,
                      username,
                      destination: Number(dest.value),
                    }),
                  ),
                );
            }
          }
          return li;
        }),
      );
      return true;
    }
    if (e.type==="error" && e.request_id==="check-update") {
      get("release-info").textContent=e.detail; return true;
    }
    if (e.request_id && e.type === "error") {
      if (waiting.has(e.request_id)) {
        waiting.get(e.request_id)(null, e.detail);
        return true;
      }
    }
    if(e.type==="asset_saved" || e.type==="asset_data"){waiting.get(e.request_id)?.(e);return true;}
    if (e.type === "uploaded") {
      waiting.get(e.transfer)?.(e);
      return true;
    }
    if (e.type === "downloaded") {
      waiting.get("file:" + e.message + ":" + (e.position || 0))?.(e);
      return true;
    }
    if (e.type === "message") waiting.get(e.message.request_id)?.(e);
    if (e.type === "typing") {
      if (e.room === selected && e.account !== account) {
        get("typing").textContent = e.username + " está escribiendo…";
        clearTimeout(typingTimer);
        typingTimer = setTimeout(() => (get("typing").textContent = ""), 3200);
      }
      return true;
    }
    if (e.type === "changed") {
      const m = e.message,
        r = rooms.get(m.room);
      if (r && r.history_revision != null && e.history_revision === r.history_revision + 1)
        r.history_revision=e.history_revision;
      if (r?.messages.has(m.id)) {
        const previous = r.messages.get(m.id);
        r.messages.set(m.id, m);
        if (r.id === selected) {
          const list = get("messages");
          const current = list.querySelector(`[data-message-id="${m.id}"]`);
          if (current) historyView.replace(current, row(m));
          if (previous.body !== m.body || previous.deleted !== m.deleted || previous.filename !== m.filename) {
            for (const reply of list.querySelectorAll(`[data-reply-to="${m.id}"]`)) {
              const target = r.messages.get(Number(reply.dataset.messageId));
              if (target) historyView.replace(reply, row(target));
            }
          }
          historyView.reset(r);
        }
      }
      if (query && searchResults.some((result) => result.id === m.id)) {
        searchResults = searchResults
          .map((result) => (result.id === m.id ? m : result))
          .filter((result) => !result.deleted && result.body.toLowerCase().includes(query.toLowerCase()));
        showResults();
      }
      return true;
    }
    if(e.type==="around"){
      if(e.room===selected && query===undefined){
        get("results").replaceChildren(...e.messages.map(m=>{const li=row(m);if(m.id===e.message)li.classList.add("anchor-message");return li;}));
        get("search-status").textContent="Contexto del mensaje";get("more-results").hidden=true;
        get("results").querySelector(".anchor-message")?.scrollIntoView({block:"nearest"});
      }
      return true;
    }
    if (e.type === "search_results") {
      if (e.room === selected && !!e.all===(get("scope").value==="all") && query === e.query && (e.before ?? null) === (cursor ?? null)) {
        searchResults.push(...e.messages);
        showResults();
        cursor = e.messages.at(-1)?.id;
        get("more-results").hidden = e.messages.length !== 50;
      }
      return true;
    }
    return false;
  }
  async function uploadFile(room,id,file,position=0) {
      let offset = 0;
      do {
        const bytes = new Uint8Array(await file.slice(offset, offset + 192 * 1024).arrayBuffer());
        let binary = "";
        for (let i = 0; i < bytes.length; i += 8192)
          binary += String.fromCharCode(...bytes.subarray(i, i + 8192));
        const data = await request({ type: "upload", room, position, offset, transfer: id, chunk: btoa(binary) }, id);
        offset += bytes.length;
        if (data.offset !== offset) throw new Error("El servidor recibió un bloque incompleto.");
      } while (offset < file.size);
  }
  async function saveAsset(room,file,kind,name) {
    if(busy) throw Error("Esperá a que termine el envío.");
    busy=true;
    try {
      const id=crypto.randomUUID();
      await uploadFile(room,id,file);
      await request({type:"create_asset",room,request_id:id,name,kind,size:file.size},id);
    } finally {busy=false;}
  }
  async function submit(body) {
    if (busy) return true;
    const files = Array.from(get("attachment").files),
      room = selected;
    if (editing) {
      if (!body) return true;
      sendCommand({ type: "edit", room, message: editing.id, body });
      reset();
      get("draft").value = "";
      return true;
    }
    if(sticker){
      busy=true;
      const asset=sticker,id=crypto.randomUUID();
      try{
        await request({type:"send",room,request_id:id,sticker:asset.id,body,reply_to:reply?.id},id);
        if(selected===room && sticker===asset){reset();if(get("draft").value.trim()===body)get("draft").value="";}
      }catch(err){status(err.message);}finally{busy=false;}
      return true;
    }
    if (!files.length) return false;
    if (files.length>1 && rooms.get(room)?.history_revision==null) {
      status("Actualizá el servidor para enviar varios adjuntos juntos."); return true;
    }
    if (files.length>10 || files.some(file=>file.size>50*1024*1024)) {
      status("Elegí hasta 10 archivos de hasta 50 MiB cada uno."); return true;
    }
    const parent=reply?.id;
    if (!lastBatch || lastBatch.room!==room || lastBatch.body!==body || lastBatch.parent!==parent ||
        lastBatch.files.length!==files.length || files.some((f,i)=>f!==lastBatch.files[i])) {
      lastBatch={room,body,parent,files,id:crypto.randomUUID()};
    }
    const {id}=lastBatch;
    busy = true;
    try {
      for (const [index,file] of files.entries()) await uploadFile(room,id,file,index);
      const [first,...extra_files]=files.map(({name,size})=>({name,size}));
      await request({type:"attach",room,request_id:id,...first,extra_files,body,reply_to:parent},id);
      if (selected===room && get("attachment").files[0]===files[0]) {
        reset();
        if (get("draft").value.trim() === body) get("draft").value = "";
      }
    } catch (err) {
      status(err.message);
    } finally {
      busy = false;
    }
    return true;
  }
  get("cancel-context").onclick = () => {
    if (editing) get("draft").value = "";
    reset();
  };
  function roomSettings(){
    const r=rooms.get(Number(get("managed-channel").value));
    get("edit-room").hidden=!r || !ChatRoles.canManageChannels();
    get("channel-rename").value=r?.name || "";
    get("room-description").value=r?.description || "";
    get("room-media-options").hidden=!r?.voice_channel;
    get("room-audio-enabled").checked=r?.audio_enabled!==false;
    get("room-video-enabled").checked=r?.video_enabled!==false;
    ChatRoles.renderChannelPicker();
    ChatRoles.renderChannelOverrides();
  }
  get("managed-channel").onchange = () => {
    roomSettings();
    get("member-list").replaceChildren();
    if (get("member-filter")) get("member-filter").value = "";
    if (ready) get("list-members").click();
  };
  get("list-members").onclick = () => {
    const room = Number(get("managed-channel").value);
    if(room) sendCommand({type:"members",room});
  };
  const checkUpdate=get("check-update"), releaseInfo=get("release-info");
  const updateBanner=get("update-banner");
  let checking=false, installing=false, dismissedVersion;
  function offerRestart(version, manual) {
    const install=async () => {
      if (installing || checking) return;
      installing=checkUpdate.disabled=true;
      try { await invoke("install_desktop_update",{version}); }
      catch(err) {
        releaseInfo.textContent=get("update-message").textContent="No se pudo instalar. "+String(err);
        updateBanner.hidden=false;
      } finally { installing=checkUpdate.disabled=false; }
    };
    releaseInfo.replaceChildren("Versión "+version+" lista. ",button("Reiniciar y actualizar",install));
    get("update-message").textContent="PrivateChat "+version+" está listo para instalar.";
    get("restart-update").onclick=install;
    get("later-update").onclick=()=>{dismissedVersion=version;updateBanner.hidden=true;};
    updateBanner.hidden=!manual && dismissedVersion===version;
  }
  async function checkForUpdate(manual) {
    if (checking || installing) return;
    checking=checkUpdate.disabled=true;
    if(manual) releaseInfo.textContent="Buscando actualización…";
    try {
      if (window.PrivateChatMobile) { await rpc({type:"check_update",platform:"harmony"}); return; }
      const update=await invoke("check_desktop_update");
      if (!update.configured) {
        if (manual) {
          currentVersion=update.current;
          releaseInfo.textContent="Esta edición portátil permite la descarga manual.";
          await rpc({type:"check_update",platform:"windows"});
        }
        return;
      }
      if (!update.version) { updateBanner.hidden=true;releaseInfo.textContent="Tenés la última versión.";return; }
      releaseInfo.textContent="Preparando PrivateChat "+update.version+"…";
      const progress=new Channel();
      progress.onmessage=({verifying,received,total})=>{
        releaseInfo.textContent=verifying ? "Verificando la firma…" :
          total ? "Descargando "+Math.floor(received*100/total)+" %" :
          "Descargando "+(received/1048576).toFixed(1)+" MiB";
      };
      await invoke("download_desktop_update",{version:update.version,progress});
      offerRestart(update.version,manual);
    } catch(err) { releaseInfo.textContent="No se pudo preparar la actualización. "+String(err); }
    finally { checking=checkUpdate.disabled=false; }
  }
  checkUpdate.onclick=()=>checkForUpdate(true);
  window.addEventListener("DOMContentLoaded",()=>{
    if(window.PrivateChatMobile) return;
    checkForUpdate(false);
    setInterval(()=>checkForUpdate(false),60*60*1000);
    window.addEventListener("online",()=>checkForUpdate(false));
  });
  // Square 128 px PNG, the only form in which the server stores profile photos.
  function portrait(image, width, height) {
    const canvas=document.createElement("canvas");
    canvas.width=canvas.height=128;
    const size=Math.min(width,height);
    canvas.getContext("2d").drawImage(image,(width-size)/2,(height-size)/2,size,size,0,0,128,128);
    return canvas.toDataURL("image/png").split(",")[1];
  }
  // The image is copied once from this device. Other members never contact the remote site.
  function importPortrait(address) {
    let url;
    try { url=new URL(address); } catch { url=undefined; }
    if(url?.protocol!=="https:") return Promise.reject(new Error("Usá una dirección https://."));
    return new Promise((resolve,reject)=>{
      const image=new Image();
      const refused=()=>reject(new Error("Ese sitio no permite copiar la imagen. Descargala y subila como archivo."));
      image.crossOrigin="anonymous";image.referrerPolicy="no-referrer";
      image.onerror=refused;
      image.onload=()=>{ try { resolve(portrait(image,image.naturalWidth,image.naturalHeight)); } catch { refused(); } };
      image.src=url.href;
    });
  }
  get("remove-avatar").onclick = () => {
    get("profile-file").value = ""; get("profile-avatar").value = "";
    get("profile-form").dataset.photo = "";
    avatar(get("profile-preview"),get("profile-name").value || get("identity").textContent);
    get("profile-file-hint").textContent = "Se quitará la foto al guardar.";
    get("remove-avatar").hidden = true;
  };
  get("profile-form").onsubmit = async (e) => {
    e.preventDefault();
    const file = get("profile-file").files[0], address = get("profile-avatar").value.trim();
    try {
      let png;
      if(file) {
        if(file.size > 12*1024*1024) throw new Error("Elegí una imagen de hasta 12 MB.");
        const bitmap=await createImageBitmap(file);
        try { png=portrait(bitmap,bitmap.width,bitmap.height); } finally { bitmap.close(); }
      } else if(address) png=await importPortrait(address);
      sendCommand({type:"profile",display_name:get("profile-name").value,avatar_png:png,avatar_url:get("profile-form").dataset.photo || null});
    } catch(err) { status("No se pudo cargar la foto. " + err.message); }
  };
  get("roles-form").onsubmit = (e) => {
    e.preventDefault();
    const username = get("role-user").value.trim();
    if (username) sendCommand({ type: "set_rank", username, rank: Number(get("role-rank").value) });
  };
  get("create-room").onsubmit = (e) => {
    e.preventDefault();
    const name = get("channel-name").value.trim();
    if (!name) return;
    const voice = get("channel-kind").value === "voice";
    const priv = Boolean(get("create-room-private")?.checked);
    const allowedRoles = priv
      ? [...(get("create-room-roles")?.querySelectorAll("input:checked") || [])].map((i) => Number(i.value))
      : [];
    sendCommand({
      type: "create_room",
      name,
      voice_channel: voice,
      description: get("create-room-description")?.value || "",
      audio_enabled: voice ? Boolean(get("create-room-audio")?.checked) : true,
      video_enabled: voice ? Boolean(get("create-room-video")?.checked) : true,
      allowed_roles: allowedRoles,
    });
    get("channel-name").value = "";
    if (get("create-room-description")) get("create-room-description").value = "";
    if (get("create-room-private")) {
      get("create-room-private").checked = false;
      get("create-room-roles-wrap").hidden = true;
    }
    if (get("create-room-panel")) {
      get("create-room-panel").hidden = true;
      get("toggle-create-room")?.setAttribute("aria-expanded", "false");
    }
  };
  get("edit-room").onsubmit = (e) => {
    e.preventDefault();
    const operation = e.submitter?.value || "settings";
    const room = Number(get("managed-channel").value);
    if (!room) return;
    if (operation === "settings") {
      sendCommand({
        type: "room_settings",
        room,
        description: get("room-description").value,
        audio_enabled: get("room-audio-enabled").checked,
        video_enabled: get("room-video-enabled").checked,
      });
    } else if (operation === "archive") {
      if (confirm("¿Archivar este canal para todos los miembros?"))
        sendCommand({ type: "archive_room", room });
    } else if (operation === "rename") {
      const name = get("channel-rename").value.trim();
      if (name) sendCommand({ type: "rename_room", room, name });
    }
  };
  get("attachment").onchange = ()=>{sticker=undefined;context();};
  function attachSticker(asset){editing=undefined;sticker=asset;get("attachment").value="";context();}
  get("draft").oninput = () => {
    if (ready && Date.now() - lastTyped > 1800) {
      lastTyped = Date.now();
      sendCommand({ type: "typing", room: selected });
    }
  };
  get("search").onsubmit = (e) => {
    e.preventDefault();
    query = get("query").value.trim();
    cursor = undefined;
    searchResults = [];
    get("results").replaceChildren();
    get("more-results").hidden = true;
    if (query) sendCommand({ type: "search", room: selected, query, all:get("scope").value==="all" });
  };
  get("more-results").onclick = () => {
    get("more-results").hidden = true;
    sendCommand({ type: "search", room: selected, query, before: cursor, all:get("scope").value==="all" });
  };
  get("alerts").onchange = () => {
    localStorage.setItem(notifyKey(selected), get("alerts").value);
    if (get("alerts").value !== "none" && window.Notification?.permission === "default")
      Notification.requestPermission().catch(() => {});
  };
  function switchRoom(id,preserveDraft) {
    if (!preserveDraft) reset();
    get("typing").textContent = "";
    query = cursor = undefined;
    searchResults = [];
    get("member-list").replaceChildren();
    get("alerts").querySelector('[value="none"]').textContent=rooms.get(id)?.private_chat ? "Silenciar mensajes y llamadas" : "Silenciados";
    get("alerts").value = localStorage.getItem(notifyKey(id)) || "all";
    get("results").replaceChildren();
    get("query").value = get("search-status").textContent = "";
    get("more-results").hidden = true;
    get("search-panel").open = false;
  }
  function disconnect(preserveDraft=false) {
    previews.clear();
    for (const [node, url] of mediaUrls) {
      if (!preserveDraft || !node.isConnected) {
        mediaUrls.delete(node);
        URL.revokeObjectURL(url);
      }
    }
    for (const end of waiting.values()) end(null, "Se cerró la conexión.");
    if (!preserveDraft) reset();
  }
  return { callsMuted(username) {
    const dm = [...rooms.values()].find(r=>r.private_chat && r.name.toLowerCase()===username.toLowerCase());
    return Boolean(dm && localStorage.getItem(notifyKey(dm.id))==="none");
  }, attachSticker, roomSettings, saveAsset, request, decorate, submit, reset, receive, switchRoom, notify, disconnect, replyTo: () => reply?.id };
})();
