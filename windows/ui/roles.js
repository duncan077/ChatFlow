"use strict";
window.ChatRoles = (() => {
  const el = (id) => document.getElementById(id);

  const P = {
    VIEW_CHANNEL: 1 << 0,
    SEND_MESSAGES: 1 << 1,
    ATTACH_FILES: 1 << 2,
    ADD_REACTIONS: 1 << 3,
    USE_STICKERS: 1 << 4,
    ADD_ASSETS: 1 << 5,
    CONNECT_VOICE: 1 << 6,
    SPEAK: 1 << 7,
    VIDEO_SHARE: 1 << 8,
    PLAY_SOUNDS: 1 << 9,
    ADD_SOUNDS: 1 << 10,
    MODERATE_MESSAGES: 1 << 11,
    MODERATE_MEMBERS: 1 << 12,
    MANAGE_CHANNELS: 1 << 13,
    MANAGE_ROLES: 1 << 14,
  };
  const DEFAULT_MEMBER =
    P.VIEW_CHANNEL |
    P.SEND_MESSAGES |
    P.ATTACH_FILES |
    P.ADD_REACTIONS |
    P.USE_STICKERS |
    P.ADD_ASSETS |
    P.CONNECT_VOICE |
    P.SPEAK |
    P.VIDEO_SHARE |
    P.PLAY_SOUNDS;

  const GLOBAL_GROUPS = [
    {
      title: "Chat y mensajes",
      items: [
        [P.VIEW_CHANNEL, "Ver y acceder a canales", "Permite ver los canales públicos y leer su historial."],
        [P.SEND_MESSAGES, "Enviar mensajes", "Permite escribir y editar mensajes propios."],
        [P.ATTACH_FILES, "Adjuntar archivos", "Permite subir imágenes, videos y archivos en el chat."],
        [P.ADD_REACTIONS, "Reaccionar", "Permite añadir reacciones a los mensajes."],
        [P.USE_STICKERS, "Enviar stickers", "Permite enviar stickers en conversaciones."],
      ],
    },
    {
      title: "Voz y medios",
      items: [
        [P.CONNECT_VOICE, "Entrar a salas de voz", "Permite conectarse a las salas de voz accesibles."],
        [P.SPEAK, "Hablar en voz", "Permite activar el micrófono en llamadas de sala."],
        [P.VIDEO_SHARE, "Cámara y pantalla", "Permite transmitir cámara o compartir pantalla."],
        [P.PLAY_SOUNDS, "Reproducir sonidos", "Permite usar la botonera de sonidos en llamadas."],
      ],
    },
    {
      title: "Contenido del servidor",
      items: [
        [P.ADD_ASSETS, "Subir emojis y stickers", "Permite agregar nuevos emojis y stickers al servidor."],
        [P.ADD_SOUNDS, "Subir sonidos", "Permite agregar clips a la botonera de sonidos."],
      ],
    },
    {
      title: "Moderación y administración",
      items: [
        [P.MODERATE_MESSAGES, "Eliminar mensajes ajenos", "Permite borrar mensajes y contenido de rangos inferiores."],
        [P.MODERATE_MEMBERS, "Moderar miembros y voz", "Permite silenciar, mover, desconectar y expulsar miembros."],
        [P.MANAGE_CHANNELS, "Crear y editar canales", "Permite crear, renombrar, configurar y archivar canales."],
        [P.MANAGE_ROLES, "Gestionar roles y permisos", "Permite crear roles, editar permisos y asignarlos a usuarios."],
      ],
    },
  ];

  const TEXT_CHANNEL_PERMS = [
    [P.VIEW_CHANNEL, "Acceso"],
    [P.SEND_MESSAGES, "Escribir"],
    [P.ATTACH_FILES, "Adjuntos"],
    [P.ADD_REACTIONS, "Reacciones"],
    [P.USE_STICKERS, "Stickers"],
  ];
  const VOICE_CHANNEL_PERMS = [
    [P.VIEW_CHANNEL, "Acceso"],
    [P.CONNECT_VOICE, "Entrar"],
    [P.SPEAK, "Hablar"],
    [P.VIDEO_SHARE, "Video"],
    [P.PLAY_SOUNDS, "Sonidos"],
  ];
  const COLOR_PRESETS = ["#8ca4ff", "#3dd68c", "#f0b85c", "#f26868", "#c084fc", "#38bdf8", "#fb7185", "#94a3b8"];

  let myPerms = DEFAULT_MEMBER;
  let myPriority = 0;
  let isOwner = false;
  let roles = [];
  let overrides = [];
  let serverChannels = [];
  let accounts = [];
  let selectedRoleId = null;
  let creatingRole = false;
  let channelOverrideRoleId = null;
  let activeSubView = "roles";
  let loaded = false;

  const has = (bit) => isOwner || (myPerms & bit) === bit;
  const roomHas = (room, bit) => {
    if (!room || room.private_chat) return true;
    const mask = typeof room.permissions === "number" ? room.permissions : DEFAULT_MEMBER;
    return (mask & bit) === bit;
  };
  const canManageChannels = () => has(P.MANAGE_CHANNELS) || rank >= 2;
  const canManageRoles = () => has(P.MANAGE_ROLES) || rank >= 3;

  function findOverride(roomId, roleId) {
    return (
      overrides.find((o) => o.room === roomId && o.role === roleId) || {
        room: roomId,
        role: roleId,
        allow: 0,
        deny: 0,
      }
    );
  }

  function triState(ov, bit) {
    if (ov.deny & bit) return "deny";
    if (ov.allow & bit) return "allow";
    return "inherit";
  }

  function applyTriBit(ov, bit, next) {
    let allow = ov.allow & ~bit;
    let deny = ov.deny & ~bit;
    if (next === "allow") allow |= bit;
    else if (next === "deny") deny |= bit;
    return { allow, deny };
  }

  function makeTriControl(label, current, disabled, onPick) {
    const group = document.createElement("div");
    group.className = "tri-control";
    group.setAttribute("role", "group");
    group.setAttribute("aria-label", label);
    for (const [val, text, title] of [
      ["deny", "✕", "Denegar " + label],
      ["inherit", "/", "Heredar " + label],
      ["allow", "✓", "Permitir " + label],
    ]) {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "tri-btn";
      b.dataset.state = val;
      b.textContent = text;
      b.title = title;
      b.setAttribute("aria-label", title);
      b.setAttribute("aria-pressed", String(current === val));
      b.disabled = disabled;
      b.onclick = () => onPick(val);
      group.append(b);
    }
    return group;
  }

  function updateOverrideLocal(roomId, roleId, allow, deny) {
    const idx = overrides.findIndex((o) => o.room === roomId && o.role === roleId);
    if (allow === 0 && deny === 0) {
      if (idx >= 0) overrides.splice(idx, 1);
    } else if (idx >= 0) {
      overrides[idx] = { room: roomId, role: roleId, allow, deny };
    } else {
      overrides.push({ room: roomId, role: roleId, allow, deny });
    }
  }

  function sendOverride(roomId, roleId, allow, deny) {
    updateOverrideLocal(roomId, roleId, allow, deny);
    sendCommand({ type: "set_role_override", room: roomId, role: roleId, allow, deny });
    renderRoleChannelMatrix();
    renderChannelOverrides();
  }

  function renderCreateRoomRoles() {
    const box = el("create-room-roles");
    if (!box) return;
    const customRoles = roles.filter((r) => !r.is_default);
    const checked = new Set(
      [...box.querySelectorAll("input:checked")].map((i) => Number(i.value)),
    );
    box.replaceChildren();
    if (!customRoles.length) {
      const empty = document.createElement("small");
      empty.className = "muted";
      empty.textContent = "Creá roles en la pestaña Roles y permisos para restringir canales.";
      box.append(empty);
      return;
    }
    for (const r of customRoles) {
      const label = document.createElement("label");
      label.className = "role-check-chip";
      const input = document.createElement("input");
      input.type = "checkbox";
      input.value = String(r.id);
      input.checked = checked.has(r.id);
      const dot = document.createElement("span");
      dot.className = "role-dot";
      if (r.color) dot.style.background = r.color;
      label.append(input, dot, document.createTextNode(r.name));
      box.append(label);
    }
  }

  function renderChannelPicker() {
    const container = el("channel-picker-list");
    const select = el("managed-channel");
    if (!container || !select) return;
    const selectedId = Number(select.value);
    const publicRooms = [...rooms.values()].filter((r) => !r.private_chat);
    container.replaceChildren();
    for (const [heading, isVoice] of [
      ["Canales de texto", false],
      ["Salas de voz", true],
    ]) {
      const list = publicRooms.filter((r) => Boolean(r.voice_channel) === isVoice);
      if (!list.length) continue;
      const section = document.createElement("div");
      section.className = "channel-picker-group";
      const h = document.createElement("small");
      h.textContent = heading;
      const chips = document.createElement("div");
      chips.className = "channel-picker-chips";
      for (const r of list) {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "channel-chip";
        btn.setAttribute("aria-pressed", String(r.id === selectedId));
        const prefix = document.createElement("span");
        prefix.className = "channel-chip-prefix";
        prefix.textContent = isVoice ? "🔊" : "#";
        const name = document.createElement("span");
        name.textContent = r.name;
        btn.append(prefix, name);
        const defRole = roles.find((ro) => ro.is_default);
        if (defRole && (findOverride(r.id, defRole.id).deny & P.VIEW_CHANNEL)) {
          const lock = document.createElement("span");
          lock.className = "channel-chip-lock";
          lock.textContent = "Privado";
          btn.append(lock);
        }
        btn.onclick = () => {
          select.value = String(r.id);
          select.dispatchEvent(new Event("change"));
          renderChannelPicker();
        };
        chips.append(btn);
      }
      section.append(h, chips);
      container.append(section);
    }
  }

  function renderChannelOverrides() {
    const section = el("channel-overrides-section");
    const roleStrip = el("channel-override-roles");
    const matrix = el("channel-override-matrix");
    if (!section || !roleStrip || !matrix) return;
    const allowed = canManageChannels() || canManageRoles();
    const roomId = Number(el("managed-channel")?.value);
    const room = rooms.get(roomId);
    section.hidden = !allowed || !room || room.private_chat;
    if (section.hidden) return;
    if (!roles.length) {
      roleStrip.replaceChildren();
      matrix.textContent = "Cargando roles…";
      return;
    }
    if (!roles.some((r) => r.id === channelOverrideRoleId)) {
      channelOverrideRoleId = roles[0].id;
    }
    roleStrip.replaceChildren();
    for (const r of roles) {
      const ov = findOverride(roomId, r.id);
      const hasCustom = (ov.allow | ov.deny) !== 0;
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "role-pill";
      btn.setAttribute("aria-pressed", String(r.id === channelOverrideRoleId));
      const dot = document.createElement("span");
      dot.className = "role-dot";
      if (r.color) dot.style.background = r.color;
      btn.append(dot, document.createTextNode(r.is_default ? r.name + " (Todos)" : r.name));
      if (hasCustom) {
        const mark = document.createElement("span");
        mark.className = "override-dot";
        mark.title = "Tiene permisos personalizados en este canal";
        btn.append(mark);
      }
      btn.onclick = () => {
        channelOverrideRoleId = r.id;
        renderChannelOverrides();
      };
      roleStrip.append(btn);
    }

    const activeRole = roles.find((r) => r.id === channelOverrideRoleId);
    if (!activeRole) return;
    const locked = !isOwner && !activeRole.is_default && activeRole.priority >= myPriority;
    const ov = findOverride(roomId, activeRole.id);
    const defs = room.voice_channel ? VOICE_CHANNEL_PERMS : TEXT_CHANNEL_PERMS;
    matrix.replaceChildren();
    for (const [bit, label] of defs) {
      const row = document.createElement("div");
      row.className = "override-row";
      const text = document.createElement("div");
      text.className = "override-row-label";
      const b = document.createElement("b");
      b.textContent = label;
      const baseAllowed = (activeRole.permissions & bit) !== 0;
      const hint = document.createElement("small");
      hint.textContent = "Base del rol: " + (baseAllowed ? "Permitido" : "Denegado");
      text.append(b, hint);
      const tri = makeTriControl(label, triState(ov, bit), locked, (next) => {
        const updated = applyTriBit(findOverride(roomId, activeRole.id), bit, next);
        sendOverride(roomId, activeRole.id, updated.allow, updated.deny);
      });
      row.append(text, tri);
      matrix.append(row);
    }
    const resetBtn = el("reset-channel-override");
    if (resetBtn) {
      resetBtn.hidden = (ov.allow | ov.deny) === 0;
      resetBtn.disabled = locked;
      resetBtn.onclick = () => sendOverride(roomId, activeRole.id, 0, 0);
    }
  }

  function renderRoleList() {
    const list = el("role-list");
    if (!list) return;
    list.replaceChildren();
    for (const r of roles) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "role-pill";
      btn.setAttribute("aria-pressed", String(!creatingRole && r.id === selectedRoleId));
      const dot = document.createElement("span");
      dot.className = "role-dot";
      if (r.color) dot.style.background = r.color;
      btn.append(dot, document.createTextNode(r.name));
      if (r.is_default) {
        const tag = document.createElement("small");
        tag.textContent = "Todos";
        btn.append(tag);
      } else {
        const prio = document.createElement("small");
        prio.textContent = "#" + r.priority;
        btn.append(prio);
      }
      btn.onclick = () => {
        creatingRole = false;
        selectedRoleId = r.id;
        renderRolesWorkspace();
      };
      list.append(btn);
    }
  }

  function renderRoleEditor() {
    const form = el("role-editor-form");
    const groupsBox = el("role-perm-groups");
    const swatches = el("role-color-swatches");
    if (!form || !groupsBox) return;

    const editing = creatingRole
      ? { id: null, name: "", color: "#8ca4ff", priority: 1, permissions: DEFAULT_MEMBER, is_default: false }
      : roles.find((r) => r.id === selectedRoleId) || roles[0];

    if (!editing) {
      form.hidden = true;
      return;
    }
    form.hidden = false;
    if (!creatingRole) selectedRoleId = editing.id;

    const readOnly =
      !canManageRoles() || (!isOwner && !editing.is_default && editing.id !== null && editing.priority >= myPriority);
    el("role-editor-title").textContent = creatingRole
      ? "Nuevo rol"
      : editing.is_default
        ? editing.name + " · Rol predeterminado"
        : "Editar rol · " + editing.name;
    el("role-edit-name").value = editing.name;
    el("role-edit-name").disabled = readOnly;
    el("role-edit-priority").value = String(editing.priority);
    el("role-edit-priority").disabled = readOnly || editing.is_default;
    el("role-edit-color").value = editing.color || "#8ca4ff";
    el("role-edit-color").disabled = readOnly;
    el("role-save-btn").disabled = readOnly;
    const delBtn = el("role-delete-btn");
    delBtn.hidden = creatingRole || editing.is_default || readOnly;
    delBtn.onclick = () => {
      if (confirm("¿Eliminar el rol \"" + editing.name + "\"? Se quitará a todos sus usuarios.")) {
        sendCommand({ type: "delete_role", id: editing.id });
      }
    };

    if (swatches) {
      swatches.replaceChildren();
      for (const hex of COLOR_PRESETS) {
        const s = document.createElement("button");
        s.type = "button";
        s.className = "color-swatch";
        s.style.background = hex;
        s.title = hex;
        s.setAttribute("aria-label", "Color " + hex);
        s.setAttribute("aria-pressed", String((editing.color || "#8ca4ff").toLowerCase() === hex));
        s.disabled = readOnly;
        s.onclick = () => {
          el("role-edit-color").value = hex;
          for (const other of swatches.children) other.setAttribute("aria-pressed", String(other === s));
        };
        swatches.append(s);
      }
    }

    groupsBox.replaceChildren();
    for (const grp of GLOBAL_GROUPS) {
      const card = document.createElement("div");
      card.className = "perm-group";
      const h = document.createElement("h4");
      h.textContent = grp.title;
      card.append(h);
      for (const [bit, label, desc] of grp.items) {
        const row = document.createElement("label");
        row.className = "row perm-row";
        const info = document.createElement("span");
        info.className = "row-text";
        const b = document.createElement("b");
        b.textContent = label;
        const small = document.createElement("small");
        small.textContent = desc;
        info.append(b, small);
        const input = document.createElement("input");
        input.type = "checkbox";
        input.className = "switch";
        input.dataset.perm = String(bit);
        input.checked = (editing.permissions & bit) !== 0;
        input.disabled = readOnly || (!isOwner && !has(bit));
        row.append(info, input);
        card.append(row);
      }
      groupsBox.append(card);
    }
  }

  function renderRoleChannelMatrix() {
    const card = el("role-channel-matrix-card");
    const box = el("role-channel-matrix");
    if (!card || !box) return;
    const editing = !creatingRole && roles.find((r) => r.id === selectedRoleId);
    if (!editing || !serverChannels.length) {
      card.hidden = true;
      return;
    }
    card.hidden = false;
    const locked =
      !(canManageRoles() || canManageChannels()) ||
      (!isOwner && !editing.is_default && editing.priority >= myPriority);
    box.replaceChildren();

    for (const [title, isVoice] of [
      ["Canales de texto", false],
      ["Salas de voz", true],
    ]) {
      const list = serverChannels.filter((c) => Boolean(c.voice_channel) === isVoice);
      if (!list.length) continue;
      const section = document.createElement("div");
      section.className = "matrix-section";
      const h = document.createElement("h4");
      h.textContent = title;
      section.append(h);

      const perms = isVoice ? VOICE_CHANNEL_PERMS : TEXT_CHANNEL_PERMS;
      for (const ch of list) {
        const ov = findOverride(ch.id, editing.id);
        const item = document.createElement("div");
        item.className = "matrix-channel";
        const head = document.createElement("div");
        head.className = "matrix-channel-head";
        const name = document.createElement("strong");
        name.textContent = (isVoice ? "🔊 " : "# ") + ch.name;
        head.append(name);
        if ((ov.allow | ov.deny) !== 0 && !locked) {
          const reset = document.createElement("button");
          reset.type = "button";
          reset.className = "link";
          reset.textContent = "Restablecer";
          reset.onclick = () => sendOverride(ch.id, editing.id, 0, 0);
          head.append(reset);
        }
        item.append(head);

        const controls = document.createElement("div");
        controls.className = "matrix-controls";
        for (const [bit, label] of perms) {
          const cell = document.createElement("div");
          cell.className = "matrix-cell";
          const lbl = document.createElement("span");
          lbl.textContent = label;
          const tri = makeTriControl(label + " en " + ch.name, triState(ov, bit), locked, (next) => {
            const updated = applyTriBit(findOverride(ch.id, editing.id), bit, next);
            sendOverride(ch.id, editing.id, updated.allow, updated.deny);
          });
          cell.append(lbl, tri);
          controls.append(cell);
        }
        item.append(controls);
        section.append(item);
      }
      box.append(section);
    }
  }

  function renderUserRoles() {
    const list = el("user-role-list");
    if (!list) return;
    const query = (el("user-role-search")?.value || "").trim().toLowerCase();
    const assignable = roles.filter((r) => !r.is_default);
    const filtered = accounts.filter(
      (a) =>
        !query ||
        a.username.toLowerCase().includes(query) ||
        (a.display_name || "").toLowerCase().includes(query),
    );
    list.replaceChildren();
    if (!filtered.length) {
      const p = document.createElement("p");
      p.className = "muted";
      p.textContent = "No se encontraron usuarios.";
      list.append(p);
      return;
    }
    for (const acc of filtered) {
      const row = document.createElement("div");
      row.className = "user-role-card";
      const header = document.createElement("div");
      header.className = "user-role-head";
      const face = document.createElement("span");
      face.className = "avatar";
      avatar(face, acc.display_name || acc.username, acc.avatar_url);
      const label = document.createElement("div");
      label.className = "friend-label";
      const strong = document.createElement("strong");
      strong.textContent = acc.display_name || acc.username;
      const handle = document.createElement("small");
      handle.textContent = "@" + acc.username;
      label.append(strong, handle);
      header.append(face, label);

      if (acc.is_owner) {
        const badge = document.createElement("span");
        badge.className = "owner-badge";
        badge.textContent = "Propietario";
        header.append(badge);
        row.append(header);
        list.append(row);
        continue;
      }

      const assigned = new Set(acc.roles || []);
      const highestTarget = Math.max(
        acc.rank * 10,
        ...assignable.filter((r) => assigned.has(r.id)).map((r) => r.priority),
      );
      const canEditUser = canManageRoles() && (isOwner || myPriority > highestTarget);

      const saveBtn = document.createElement("button");
      saveBtn.type = "button";
      saveBtn.className = "primary";
      saveBtn.textContent = "Guardar";
      saveBtn.hidden = true;
      header.append(saveBtn);
      row.append(header);

      const chips = document.createElement("div");
      chips.className = "user-role-chips";
      const current = new Set(assigned);
      const syncDirty = () => {
        const changed =
          current.size !== assigned.size || [...current].some((id) => !assigned.has(id));
        saveBtn.hidden = !changed;
      };
      for (const r of assignable) {
        const chip = document.createElement("button");
        chip.type = "button";
        chip.className = "role-toggle-chip";
        chip.setAttribute("aria-pressed", String(current.has(r.id)));
        const dot = document.createElement("span");
        dot.className = "role-dot";
        if (r.color) dot.style.background = r.color;
        chip.append(dot, document.createTextNode(r.name));
        const roleLocked = !canEditUser || (!isOwner && r.priority >= myPriority);
        chip.disabled = roleLocked;
        chip.onclick = () => {
          if (current.has(r.id)) current.delete(r.id);
          else current.add(r.id);
          chip.setAttribute("aria-pressed", String(current.has(r.id)));
          syncDirty();
        };
        chips.append(chip);
      }
      saveBtn.onclick = () => {
        saveBtn.disabled = true;
        sendCommand({ type: "set_account_roles", username: acc.username, roles: [...current] });
      };
      row.append(chips);
      list.append(row);
    }
  }

  function renderRolesWorkspace() {
    renderRoleList();
    renderRoleEditor();
    renderRoleChannelMatrix();
    renderUserRoles();
    renderCreateRoomRoles();
    renderChannelPicker();
    renderChannelOverrides();
  }

  function applyVisibility() {
    const channelsAdmin = canManageChannels();
    const rolesAdmin = canManageRoles();
    if (el("manage-rooms")) el("manage-rooms").hidden = !channelsAdmin;
    if (el("edit-room")) el("edit-room").hidden = !channelsAdmin || !rooms.get(Number(el("managed-channel")?.value));
    if (el("toggle-create-room")) el("toggle-create-room").hidden = !channelsAdmin;
    if (el("roles-tab")) el("roles-tab").hidden = !(rolesAdmin || channelsAdmin);
    if (el("roles-form")) el("roles-form").hidden = !isOwner && rank < 3;
    if (el("new-role-btn")) el("new-role-btn").hidden = !rolesAdmin;
    if (el("roles-view-users")) el("roles-view-users").hidden = !rolesAdmin;
    if (el("sound-upload")) el("sound-upload").hidden = !has(P.ADD_SOUNDS);
    applyActiveRoomPermissions();
  }

  function applyActiveRoomPermissions() {
    const r = rooms.get(selected);
    const canSend = !r || roomHas(r, P.SEND_MESSAGES);
    const canAttach = !r || roomHas(r, P.ATTACH_FILES);
    const draft = el("draft");
    if (draft) {
      draft.disabled = !r || !canSend;
      draft.placeholder =
        r && !canSend ? "No tenés permiso para escribir en este canal." : "Escribí un mensaje";
    }
    const sendBtn = el("send");
    if (sendBtn) sendBtn.disabled = !ready || !r || !canSend;
    const attachInput = el("attachment");
    if (attachInput) attachInput.disabled = !r || !canSend || !canAttach;
    const attachLabel = document.querySelector("#composer .attach");
    if (attachLabel) attachLabel.classList.toggle("is-disabled", !r || !canSend || !canAttach);

    const vr = rooms.get(voiceRoom);
    const enterVoice = el("enter-voice");
    if (enterVoice && vr) {
      const canConnect = roomHas(vr, P.CONNECT_VOICE);
      if (!canConnect) {
        enterVoice.disabled = true;
        enterVoice.title = "No tenés permiso para entrar a esta sala de voz.";
      } else {
        enterVoice.title = "";
      }
    }
  }

  function refresh() {
    if (!ready || !(canManageChannels() || canManageRoles())) return;
    sendCommand({ type: "list_roles" });
  }

  function setPermissions(permsMask, nextRank) {
    if (typeof permsMask === "number") myPerms = permsMask;
    if (typeof nextRank === "number") {
      rank = nextRank;
      isOwner = nextRank >= 3;
    }
    applyVisibility();
  }

  function receive(e) {
    if (e.type === "roles_state") {
      loaded = true;
      myPerms = typeof e.my_permissions === "number" ? e.my_permissions : myPerms;
      myPriority = typeof e.my_priority === "number" ? e.my_priority : myPriority;
      isOwner = Boolean(e.is_owner);
      roles = e.roles || [];
      overrides = e.overrides || [];
      serverChannels = e.channels || [];
      accounts = e.accounts || [];
      if (!creatingRole && !roles.some((r) => r.id === selectedRoleId)) {
        selectedRoleId = roles[0]?.id ?? null;
      }
      applyVisibility();
      renderRolesWorkspace();
      return true;
    }
    if (e.type === "roles_changed") {
      if (loaded || !el("settings")?.hidden) refresh();
      return true;
    }
    if (e.type === "permissions_updated") {
      if (typeof e.permissions === "number") myPerms = e.permissions;
      if (typeof e.rank === "number") {
        rank = e.rank;
        isOwner = e.rank >= 3;
      }
      if (e.rooms && typeof e.rooms === "object") {
        for (const [idStr, mask] of Object.entries(e.rooms)) {
          const r = rooms.get(Number(idStr));
          if (r) r.permissions = mask;
        }
      }
      applyVisibility();
      PrivateChatCalls.refreshRooms();
      return true;
    }
    return false;
  }

  function init() {
    const toggleCreate = el("toggle-create-room");
    const createPanel = el("create-room-panel");
    const cancelCreate = el("cancel-create-room");
    const kindSelect = el("channel-kind");
    const kindButtons = document.querySelectorAll("[data-channel-kind]");
    const syncKindUI = () => {
      const voice = kindSelect?.value === "voice";
      for (const b of kindButtons) b.setAttribute("aria-pressed", String(b.dataset.channelKind === (voice ? "voice" : "text")));
      if (el("create-room-media")) el("create-room-media").hidden = !voice;
    };
    for (const b of kindButtons) {
      b.onclick = () => {
        if (kindSelect) kindSelect.value = b.dataset.channelKind;
        syncKindUI();
      };
    }
    if (kindSelect) kindSelect.onchange = syncKindUI;
    syncKindUI();

    if (el("create-room-private")) {
      el("create-room-private").onchange = () => {
        const priv = el("create-room-private").checked;
        if (el("create-room-roles-wrap")) el("create-room-roles-wrap").hidden = !priv;
        if (priv && !roles.length) refresh();
      };
    }
    if (toggleCreate && createPanel) {
      toggleCreate.onclick = () => {
        const opening = createPanel.hidden;
        createPanel.hidden = !opening;
        toggleCreate.setAttribute("aria-expanded", String(opening));
        if (opening) {
          if (!roles.length) refresh();
          el("channel-name")?.focus();
        }
      };
    }
    if (cancelCreate && createPanel) {
      cancelCreate.onclick = () => {
        createPanel.hidden = true;
        toggleCreate?.setAttribute("aria-expanded", "false");
      };
    }

    const newRoleBtn = el("new-role-btn");
    if (newRoleBtn) {
      newRoleBtn.onclick = () => {
        creatingRole = true;
        renderRolesWorkspace();
        el("role-edit-name")?.focus();
      };
    }
    const roleForm = el("role-editor-form");
    if (roleForm) {
      roleForm.onsubmit = (e) => {
        e.preventDefault();
        let mask = 0;
        for (const input of el("role-perm-groups").querySelectorAll("input[data-perm]")) {
          if (input.checked) mask |= Number(input.dataset.perm);
        }
        sendCommand({
          type: "save_role",
          id: creatingRole ? null : selectedRoleId,
          name: el("role-edit-name").value.trim(),
          color: el("role-edit-color").value.trim(),
          priority: Math.max(0, Number(el("role-edit-priority").value) || 0),
          permissions: mask,
        });
        creatingRole = false;
      };
    }

    for (const tabBtn of document.querySelectorAll("[data-roles-view]")) {
      tabBtn.onclick = () => {
        activeSubView = tabBtn.dataset.rolesView;
        for (const other of document.querySelectorAll("[data-roles-view]")) {
          other.setAttribute("aria-pressed", String(other === tabBtn));
        }
        if (el("roles-editor-view")) el("roles-editor-view").hidden = activeSubView !== "roles";
        if (el("roles-users-view")) el("roles-users-view").hidden = activeSubView !== "users";
      };
    }
    if (el("user-role-search")) el("user-role-search").oninput = renderUserRoles;
    if (el("member-filter")) {
      el("member-filter").oninput = () => {
        const q = el("member-filter").value.trim().toLowerCase();
        for (const li of el("member-list").children) {
          li.hidden = Boolean(q) && !li.textContent.toLowerCase().includes(q);
        }
      };
    }
  }

  function disconnect() {
    loaded = false;
    roles = [];
    overrides = [];
    serverChannels = [];
    accounts = [];
    selectedRoleId = null;
    channelOverrideRoleId = null;
    creatingRole = false;
    myPerms = DEFAULT_MEMBER;
    myPriority = 0;
    isOwner = false;
  }

  return {
    P,
    init,
    has,
    roomHas,
    canManageChannels,
    canManageRoles,
    setPermissions,
    applyVisibility,
    applyActiveRoomPermissions,
    refresh,
    receive,
    disconnect,
    renderChannelPicker,
    renderChannelOverrides,
  };
})();
