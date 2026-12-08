/* pidoors web GUI. Vanilla JS, one SSE stream, markdown via marked. */
(() => {
  "use strict";
  const $ = (sel) => document.querySelector(sel);
  const el = {
    agents: $("#agents"), chat: $("#chat"), name: $("#chat-name"), state: $("#chat-state"),
    usage: $("#chat-usage"), teamInfo: $("#team-info"), input: $("#input"), prompt: $("#prompt-label"), toast: $("#toast"),
    status: $("#statusbar"), send: $("#send"), counts: $("#counts"), version: $("#pi-version"),
    help: $("#help"), helpText: $("#help-text"), palette: $("#palette"), paletteInput: $("#palette-input"),
    paletteList: $("#palette-list"), chats: $("#chats"), chatList: $("#chat-list"), chatTitle: $("#chat-title"), teams: $("#teams"), teamGrid: $("#team-grid"), wizard: $("#wizard"), wizardBody: $("#wizard-body"), teamFilter: $("#team-filter"), teamFilterCount: $("#team-filter-count"), suggest: $("#suggest"),
  };

  const state = {
    agents: [], commands: [], selected: null, history: {}, historyPos: {},
    transcripts: new Map(), follow: true, abortArmedAt: 0, refreshing: new Set(), dirty: new Set(),
    timers: new Map(), helpText: "",
  };

  // ------------------------------------------------------------------ api
  async function api(path, body, method = "POST") {
    const r = await fetch(path, body === undefined ? { method } : { method, headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    const j = await r.json().catch(() => ({}));
    if (!r.ok || j.error) throw new Error(j.error || r.statusText);
    return j;
  }

  // ---------------------------------------------------------------- state
  function current() { return state.agents.find((a) => a.name === state.selected); }

  const touch = matchMedia("(pointer: coarse)").matches;

  let stateSeq = 0; // increments per request; a late response never overwrites a newer one
  async function fetchState() {
    const seq = ++stateSeq;
    const s = await api("/api/state", undefined, "GET");
    if (seq !== stateSeq) return null; // superseded
    return s;
  }

  /** The loaded team's leader heads the list; everyone else stays alphabetical. */
  function leaderFirst(agents) {
    const lead = state.team?.leader_agent;
    return lead ? [...agents].sort((a, b) => (b.name === lead) - (a.name === lead)) : agents;
  }

  function setState(s) {
    state.team = s.team; state.agents = leaderFirst(s.agents); state.commands = s.commands; state.helpText = s.help;
    if (s.chat) state.chat = s.chat;
    state.wizard = s.wizard;
    state.avatars = s.avatars;
    renderAvatarsButton();
    renderTeamInfo(); renderChatTitle();
    el.version.textContent = "pi " + s.pi_version;
    el.helpText.textContent = s.help;
    if (!state.selected || !state.agents.some((a) => a.name === state.selected)) {
      state.selected = (state.agents[0] || {}).name || null;
    }
    renderSidebar(); renderHeader(); renderCounts();
  }

  function renderTeamInfo() {
    const t = state.team;
    if (!t) { el.teamInfo.classList.add("hidden"); el.teamInfo.textContent = ""; return; }
    el.teamInfo.classList.remove("hidden");
    el.teamInfo.textContent = t.title;
    el.teamInfo.title = [`Team ${t.id}, led by ${t.leader_alias || t.leader}`, t.mission, t.kind && `${t.kind}${t.years ? `, ${t.years}` : ""}`, t.creators, t.setting, "", "How the team works: " + t.dynamics].filter(Boolean).join("\n");
  }

  // ------------------------------------------------------------- team wizard
  function renderWizard() {
    const w = state.wizard || { step: "idle" };
    const b = el.wizardBody;
    b.innerHTML = "";
    const step = document.createElement("div"); step.className = "step";
    const row = (...nodes) => { const r = document.createElement("div"); r.className = "row"; r.append(...nodes); return r; };
    const btn = (label, cls, onclick) => { const x = document.createElement("button"); x.className = cls; x.textContent = label; x.onclick = onclick; return x; };
    const text = (t, cls) => { const d = document.createElement("div"); d.className = cls || "muted"; d.textContent = t; return d; };
    const spacer = () => { const s = document.createElement("span"); s.className = "spacer"; return s; };
    const chip = (display, role, leader, avatar, fullName) => { const c = document.createElement("span"); c.className = "chip" + (leader ? " leader" : ""); c.innerHTML = `<b>${escapeHtml(display)}</b><br><span class="role">${escapeHtml(role)}</span>`; c.prepend(avatarEl({ name: fullName || display, avatar }, 22)); return c; };
    const spinner = (t) => { const d = document.createElement("div"); d.innerHTML = `<span class="spinner"></span>${escapeHtml(t)}`; return d; };
    const input = (id, placeholder) => { const i = document.createElement("input"); i.type = "text"; i.id = id; i.placeholder = placeholder; i.autocomplete = "off"; return i; };
    const cancel = btn("Cancel", "secondary", () => api("/api/wizard/cancel", {}).catch(() => {}));
    if (w.step === "idle") {
      const name = input("wizard-name", "Team name — e.g. Brooklyn Nine-Nine, the Expanse crew, Ocean's Eleven");
      const hint = input("wizard-hint", "Optional hint: year, medium, creator…");
      const go = btn("Research", "primary", async () => { try { await api("/api/wizard/start", { name: name.value, hint: hint.value }); } catch (e) { toast(e.message); } });
      name.onkeydown = (e) => { if (e.key === "Enter") go.click(); };
      step.append(text("Which team? Name it; pidoors searches the web to identify it, you confirm, then it researches every member and adds the team to the menu."), name, hint, row(go));
      setTimeout(() => name.focus(), 50);
    } else if (w.step === "researching") {
      step.append(spinner(`Searching the web for “${w.name}”…`), row(cancel));
    } else if (w.step === "confirming") {
      const p = w.profile;
      const card = document.createElement("div"); card.className = "profile";
      card.innerHTML = `<h3>${escapeHtml(p.source?.title || "")}</h3>
        <div class="muted">${escapeHtml([p.source?.kind, p.source?.years].filter(Boolean).join(" · "))}${p.source?.creators ? ` — ${escapeHtml(p.source.creators)}` : ""}</div>
        ${p.setting ? `<div>${escapeHtml(p.setting)}</div>` : ""}
        ${p.mission ? `<div><b>Mission:</b> ${escapeHtml(p.mission)}</div>` : ""}`;
      const people = document.createElement("div"); people.className = "people";
      people.appendChild(chip(p.leader?.alias || p.leader?.name || "?", p.leader?.role || "leader", true, p.leader?.avatar, p.leader?.name || p.leader?.alias || "?"));
      for (const m of p.members || []) people.appendChild(chip(m.alias || m.name, m.role || "", false, m.avatar, m.name));
      card.appendChild(people);
      const hint = input("wizard-hint2", "Not it? Say what you meant (year, medium, creator…)");
      const yes = btn("Yes, this is it — research the members", "primary", () => api("/api/wizard/confirm", {}).catch((e) => toast(e.message)));
      const again = btn("Try again", "secondary", () => api("/api/wizard/retry", { hint: hint.value || "a different team" }).catch((e) => toast(e.message)));
      step.append(text("Is this the team you meant?"), card, hint, row(yes, again, spacer(), cancel));
    } else if (w.step === "detailing") {
      const n = (w.profile?.members?.length || 0) + 1;
      step.append(spinner(`Researching ${n} members in depth — archetypes, quirks, voice, relationships. This takes a few minutes; you can keep chatting meanwhile.`), row(cancel));
    } else if (w.step === "done") {
      const t = w.team;
      step.append(text(`Saved “${t.source?.title || t.id}” with ${(t.members?.length || 0) + 1} agents. It is in the teams menu now.`, ""), text(w.path, "muted"));
      step.append(row(btn("Load this team", "primary", async () => { el.wizard.close(); try { const r = await api("/api/wizard/load", {}); if (r.message) toast(r.message); } catch (e) { toast(e.message); } }), btn("Close", "secondary", () => el.wizard.close())));
    } else if (w.step === "failed") {
      const hint = input("wizard-hint3", "Optional hint before trying again");
      step.append(text(w.message, "error"), hint, row(btn("Try again", "primary", () => api("/api/wizard/retry", { hint: hint.value }).catch((e) => toast(e.message))), cancel));
    }
    b.appendChild(step);
  }

  /** Every team card has its own photo button; one search runs at a time,
   *  and the card it is for shows the progress. */
  function renderAvatarsButton() {
    const j = state.avatars || { stage: "idle" };
    const busy = j.stage === "searching" || j.stage === "downloading";
    for (const b of document.querySelectorAll(".team-card .btn-photos")) {
      const mine = busy && j.team === b.dataset.team;
      b.disabled = busy;
      b.textContent = !mine ? "Find photos" : j.stage === "searching" ? "Searching…" : `Downloading ${j.done + 1}/${j.total}…`;
    }
  }

  function setStateApi() {
    api("/api/state", undefined, "GET").then((s) => { setState(s); refreshTranscript(state.selected, true); }).catch(() => {});
  }

  function openWizard() {
    el.teams.close();
    renderWizard();
    if (!el.wizard.open) el.wizard.showModal();
  }

  function renderChatTitle() {
    const c = state.chat;
    if (!c) { el.chatTitle.classList.add("hidden"); return; }
    el.chatTitle.classList.remove("hidden");
    el.chatTitle.textContent = c.title || "New chat";
    el.chatTitle.title = `Chat started ${c.date}${c.agents?.length ? `, ${c.agents.length} agent${c.agents.length > 1 ? "s" : ""} so far` : ""}`;
  }

  async function openChats() {
    try {
      const { chats } = await api("/api/chats", undefined, "GET");
      el.chatList.innerHTML = "";
      for (const c of chats) {
        const li = document.createElement("li"); li.className = c.current ? "current" : ""; li.dataset.id = c.id;
        const n = document.createElement("span"); n.className = "n"; n.textContent = String(c.n).padStart(2, " ");
        const title = document.createElement("span"); title.className = "title" + (c.title ? "" : " new"); title.textContent = c.title || "(new chat)";
        const meta = document.createElement("span"); meta.className = "meta";
        meta.innerHTML = `${c.date}${c.team ? ` · team <span class="team">${escapeHtml(c.team)}</span>` : ""}${c.agents?.length ? ` · ${c.agents.map(escapeHtml).join(", ")}` : ""}`;
        li.append(n, title);
        if (!c.current) {
          const del = document.createElement("button"); del.className = "del"; del.textContent = "delete";
          del.onclick = async (e) => { e.stopPropagation(); await api("/api/chats/delete", { id: c.id }); await openChats(); };
          li.appendChild(del);
        }
        li.appendChild(meta);
        li.onclick = async () => { if (c.current) return; el.chats.close(); const r = await api("/api/chats/switch", { id: c.id }); if (r.chat) toast(`chat ${r.chat.n}: ${r.chat.title || "(new chat)"}`); };
        el.chatList.appendChild(li);
      }
    } catch (e) { toast(e.message); }
    if (!el.chats.open) el.chats.showModal();
  }

  async function newChat() {
    el.chats.close();
    try { const r = await api("/api/chats/new", {}); toast(`new chat ${r.chat.n}`); } catch (e) { toast(e.message); }
  }

  function renderSidebar() {
    // Diff against the existing list: reorder/add/remove only what changed.
    const byName = new Map([...el.agents.children].map((li) => [li.dataset.name, li]));
    state.agents.forEach((a, i) => {
      let li = byName.get(a.name);
      if (!li) {
        li = document.createElement("li"); li.dataset.name = a.name;
        li.append(Object.assign(document.createElement("span"), { className: "name" }),
                  Object.assign(document.createElement("span"), { className: "badge" }),
                  Object.assign(document.createElement("span"), { className: "meta" }));
      li.prepend(avatarEl(a, 26));
        li.onclick = () => select(a.name);
      }
      byName.delete(a.name); // seen: not stale
      if (el.agents.children[i] !== li) el.agents.insertBefore(li, el.agents.children[i] ?? null);
      li.classList.toggle("selected", a.name === state.selected);
      const nameEl = li.querySelector(".name");
      nameEl.classList.toggle("working", !!a.running);
      if (nameEl.textContent !== a.name) nameEl.textContent = a.name;
      const badge = li.querySelector(".badge");
      const cls = "badge " + (a.unread ? "unread" : a.running ? "running" : "");
      const txt = a.unread ? "●" : a.running ? "⟳" : "";
      if (badge.className !== cls) badge.className = cls;
      if (badge.textContent !== txt) badge.textContent = txt;
      const meta = shortModel(a.model) + (a.total_tokens ? " · " + compact(a.total_tokens) : "");
      if (li.querySelector(".meta").textContent !== meta) li.querySelector(".meta").textContent = meta;
    });
    for (const stale of byName.values()) stale.remove();
  }

  function renderHeader() {
    const a = current();
    if (!a) { el.name.textContent = "—"; el.prompt.textContent = ""; return; }
    if (el.name.textContent !== a.name) el.name.textContent = a.name;
    el.name.classList.toggle("working", !!a.running);
    if (!el.avatarSlot) { el.avatarSlot = document.createElement("span"); el.avatarSlot.id = "chat-avatar"; el.name.parentNode.insertBefore(el.avatarSlot, el.name); }
    const cur = el.avatarSlot.firstChild;
    if (!cur || cur.dataset.name !== a.name) { el.avatarSlot.replaceChildren(avatarEl(a, 40)); el.avatarSlot.firstChild.dataset.name = a.name; }
    const stateText = a.running ? "Working" : a.started ? "Idle" : "Not started";
    if (el.state.textContent !== stateText) el.state.textContent = stateText;
    const stateCls = a.running ? "running" : "muted";
    if (el.state.className !== stateCls) el.state.className = stateCls;
    let usage = shortModel(a.model || "default");
    if (a.total_tokens) {
      usage += ` · ${a.total_tokens.toLocaleString()} tokens`;
      if (a.context_window) usage += ` · ${Math.min(100, Math.ceil(a.total_tokens * 100 / a.context_window))}% ctx`;
    } else usage += " · fresh";
    if (a.cost_usd > 0) usage += ` · $${a.cost_usd.toFixed(3)}`;
    el.usage.textContent = usage;
    el.prompt.textContent = `To ${a.name}`;
    renderSend();
    document.title = `${a.name} · pidoors`;
  }

  function renderCounts() {
    const running = state.agents.filter((a) => a.running).length;
    const started = state.agents.filter((a) => a.started).length;
    el.counts.textContent = `${state.agents.length} agents, ${running ? `${running} working` : `${started} started`}`;
    el.status.textContent = "Enter sends. Shift+Enter adds a line. Ctrl+Enter redirects a working agent. Esc twice stops it. Ctrl+K for commands.";
  }

  async function select(name) {
    state.selected = name; state.follow = true; state.abortArmedAt = 0;
    const a = current(); if (a) a.unread = false;
    await api(`/api/select/${encodeURIComponent(name)}`).catch(() => {});
    renderSidebar(); renderHeader();
    el.agents.querySelector("li.selected")?.scrollIntoView({ block: "nearest", inline: "nearest" });
    await refreshTranscript(name, true);
  }

  function nextAgent(dir) {
    const i = state.agents.findIndex((a) => a.name === state.selected);
    const n = state.agents.length; if (!n) return;
    select(state.agents[(i + dir + n) % n].name);
  }

  function nextUnread() {
    const i = state.agents.findIndex((a) => a.name === state.selected);
    for (let k = 1; k <= state.agents.length; k++) {
      const a = state.agents[(i + k) % state.agents.length];
      if (a.unread) return select(a.name);
    }
  }

  // ------------------------------------------------------------ transcript
  /** Coalesce a burst of events into one fetch (streaming emits many per second). */
  function scheduleRefresh(name) {
    if (state.timers.has(name)) return;
    state.timers.set(name, setTimeout(() => { state.timers.delete(name); refreshTranscript(name); }, 60));
  }

  async function refreshTranscript(name, force = false) {
    if (name !== state.selected && !force) return;
    if (state.refreshing.has(name)) { state.dirty.add(name); return; }
    state.refreshing.add(name);
    try {
      const { blocks } = await api(`/api/transcript/${encodeURIComponent(name)}`, undefined, "GET");
      const prevLen = (state.transcripts.get(name) || []).length;
      state.transcripts.set(name, blocks);
      const expanded = new Set([...el.chat.querySelectorAll(".tool.expanded, .thinking.expanded")].map((n) => n.dataset.key));
      if (name === state.selected) renderChat(blocks, expanded, prevLen !== blocks.length);
    } catch (e) { toast(e.message); }
    finally {
      state.refreshing.delete(name);
      if (state.dirty.delete(name)) scheduleRefresh(name);
    }
  }

  function md(text) {
    // A lone `~` is an approximation ("~20 bytes"), not strikethrough; marked's GFM
    // mode would cross out text between two of them. Keep `~~word~~` working.
    const safe = text.replace(/(^|[^~])~(?!~)/g, "$1\\~");
    try { return sanitize(marked.parse(safe, { breaks: true, gfm: true })); } catch { return escapeHtml(text); }
  }

  // Agent text can carry anything a web page or tool put into it, so the
  // HTML marked produces is reduced to an allowlist before it reaches the
  // page: known formatting tags, a few attributes, http(s)/mailto links only.
  const SAFE_TAGS = new Set(["A", "B", "BLOCKQUOTE", "BR", "CODE", "DEL", "EM", "H1", "H2", "H3", "H4", "H5", "H6", "HR", "I", "INPUT", "LI", "OL", "P", "PRE", "S", "STRONG", "SUB", "SUP", "TABLE", "TBODY", "TD", "TH", "THEAD", "TR", "UL"]);
  const SAFE_ATTRS = { A: ["href", "title"], CODE: ["class"], OL: ["start"], TD: ["align"], TH: ["align"], INPUT: ["type", "checked", "disabled"] };
  function sanitize(html) {
    // A <template> parses without running scripts or loading anything.
    const t = document.createElement("template");
    t.innerHTML = html;
    for (const node of [...t.content.querySelectorAll("*")]) {
      if (!t.content.contains(node)) continue; // went away with its parent
      const ok = SAFE_TAGS.has(node.tagName) && (node.tagName !== "INPUT" || node.getAttribute("type") === "checkbox");
      if (!ok) { node.replaceWith(document.createTextNode(node.outerHTML)); continue; }
      for (const a of [...node.attributes]) {
        if (!(SAFE_ATTRS[node.tagName] || []).includes(a.name)) node.removeAttribute(a.name);
      }
      if (node.tagName === "A") {
        if (!/^(https?:|mailto:)/i.test(node.getAttribute("href") || "")) node.removeAttribute("href");
        node.setAttribute("target", "_blank");
        node.setAttribute("rel", "noopener noreferrer");
      }
      if (node.tagName === "INPUT") node.setAttribute("disabled", "");
    }
    return t.innerHTML;
  }

  function escapeHtml(s) { return s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c])); }

  /** Incremental: a block's DOM node is kept while its content is unchanged, so
   *  streaming only touches the one block that is growing and nothing flickers. */
  function renderChat(blocks, expanded, structureChanged) {
    const atBottom = el.chat.scrollHeight - el.chat.scrollTop - el.chat.clientHeight < 40;
    let inner = el.chat.querySelector(".inner");
    if (!inner) { inner = document.createElement("div"); inner.className = "inner"; el.chat.replaceChildren(inner); }
    const existing = [...inner.children];
    blocks.forEach((b, i) => {
      const key = JSON.stringify(b) + "\u0000" + (expanded.has(`${b.type}:${i}:${b.id || ""}`) ? "1" : "0");
      const cur = existing[i];
      if (cur && cur.__key === key) return; // unchanged: keep the node (and its animations)
      const node = renderBlock(b, i, expanded);
      node.__key = key;
      if (cur) inner.replaceChild(node, cur); else inner.appendChild(node);
    });
    for (const extra of existing.slice(blocks.length)) extra.remove();
    if (state.follow || atBottom || structureChanged) el.chat.scrollTop = el.chat.scrollHeight;
  }

  function renderBlock(b, i, expanded) {
    const d = document.createElement("div");
    d.className = "block " + b.type;
    d.dataset.key = `${b.type}:${i}:${b.id || ""}`;
    switch (b.type) {
      case "user":
        d.textContent = b.text;
        // Only what the user typed can be shared, not teammates' messages.
        if (!/^\[(hand-off from |reply from |round-table )/.test(b.text)) {
          const share = document.createElement("button"); share.className = "link share"; share.textContent = "Share";
          share.title = "Publish this request and its answer as a web page";
          share.onclick = () => openShare(i);
          d.appendChild(share);
        }
        break;
      case "assistant": {
        const m = document.createElement("div"); m.className = "md"; m.innerHTML = md(b.text);
        const cur = state.agents.find((x) => x.name === state.selected);
        if (cur) d.appendChild(avatarEl(cur, 28));
        d.appendChild(m); if (b.streaming) d.classList.add("streaming"); break;
      }
      case "thinking": {
        const lines = b.text.split("\n").filter((l) => l.trim()).length;
        const head = document.createElement("span"); head.className = "head";
        head.textContent = firstLine(b.text).slice(0, 160); head.title = lines > 1 ? `${lines} lines. Click to expand.` : "";
        const body = document.createElement("div"); body.className = "body"; body.textContent = b.text;
        d.append(head, body);
        head.onclick = () => d.classList.toggle("expanded");
        break;
      }
      case "notice":
        d.textContent = b.text; if (b.level !== "info") d.classList.add(b.level); break;
      case "tool": {
        if (expanded && expanded.has(d.dataset.key)) d.classList.add("expanded");
        if (b.status === "running") d.classList.add("running");
        if (b.status === "error") d.classList.add("error");
        const head = document.createElement("div"); head.className = "head";
        const mark = { running: "…", ok: "✓", error: "✕", skipped: "–" }[b.status] || "·";
        head.innerHTML = `<span class="mark">${mark}</span><span class="tname">${escapeHtml(b.name)}</span> <span class="args">${escapeHtml(b.args)}</span>` +
          (b.duration_ms != null ? ` <span class="dur">${fmtDuration(b.duration_ms)}</span>` : "");
        head.onclick = () => { d.classList.toggle("expanded"); };
        const body = document.createElement("div"); body.className = "body"; body.textContent = b.result || "(no output)";
        d.append(head, body); break;
      }
      default: d.textContent = JSON.stringify(b);
    }
    return d;
  }

  function firstLine(s) { return (s.split("\n").find((l) => l.trim()) || "").slice(0, 400); }
  function fmtDuration(ms) { return ms < 1000 ? `${ms} ms` : ms < 60000 ? `${(ms / 1000).toFixed(1)} s` : `${Math.floor(ms / 60000)}m ${String(Math.floor(ms % 60000 / 1000)).padStart(2, "0")}s`; }
  /** 128×128 avatar as an SVG data URI: the agent's emoji (or initials) on a
   *  colour pair derived from its name, so it is stable and needs no network. */
  function avatarUri(name, emoji) {
    let h = 0; for (const c of name) h = (h * 31 + c.codePointAt(0)) >>> 0;
    // Greys only, a slightly different shade per agent.
    const l = 26 + (h % 5) * 4;
    const bg1 = `hsl(60 3% ${l + 8}%)`, bg2 = `hsl(60 3% ${l}%)`;
    const text = emoji && emoji.trim() ? `<text x="64" y="66" font-size="70" text-anchor="middle" dominant-baseline="central">${emoji}</text>`
      : `<text x="64" y="68" font-size="44" font-weight="700" text-anchor="middle" dominant-baseline="central" fill="#fff" font-family="-apple-system,Segoe UI,Roboto,sans-serif">${escapeHtml(initials(name))}</text>`;
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="128" height="128" viewBox="0 0 128 128"><defs><radialGradient id="g" cx="30%" cy="25%"><stop offset="0" stop-color="${bg1}"/><stop offset="1" stop-color="${bg2}"/></radialGradient></defs><rect width="128" height="128" fill="url(#g)"/>${text}</svg>`;
    return "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg);
  }
  function initials(name) {
    const parts = name.replace(/^[-_]+|[-_]+$/g, "").split(/[-_\s]+/).filter(Boolean);
    return (parts.length >= 2 ? parts[0][0] + parts[1][0] : (parts[0] || "?").slice(0, 2)).toUpperCase();
  }
  /** The stored photo when there is one (`/api/avatar/<agent>`), else the emoji SVG. */
  function avatarEl(a, size) {
    const img = document.createElement("img");
    img.className = "avatar"; img.width = size; img.height = size;
    img.alt = "";
    img.style.width = size + "px"; img.style.height = size + "px";
    if (a.avatar_image) {
      const v = (a.avatar_image.match(/v=(\d+)/) || [])[1] || Date.now();
      img.dataset.photo = "/api/avatar/" + encodeURIComponent(a.name) + "?v=" + v;
      img.src = img.dataset.photo;
      img.onerror = () => { img.onerror = null; img.src = avatarUri(a.name, a.avatar); };
    } else {
      img.src = avatarUri(a.name, a.avatar);
    }
    return img;
  }

  function shortModel(m) { if (!m) return "default"; const n = m.split("/").pop(); return n.length > 22 ? n.slice(0, 21) + "…" : n; }
  function compact(n) { return n >= 1e6 ? (n / 1e6).toFixed(1) + "M" : n >= 1e4 ? Math.round(n / 1e3) + "k" : n >= 1e3 ? (n / 1e3).toFixed(1) + "k" : String(n); }

  // ---------------------------------------------------------------- input
  async function submit(text, steer = false) {
    const a = current(); if (!a) return;
    text = text.trim(); if (!text) return;
    const h = (state.history[a.name] = state.history[a.name] || []);
    if (!text.startsWith("/")) { h.push(text); state.historyPos[a.name] = h.length; }
    try {
      const r = await api("/api/command", { agent: a.name, text, steer });
      if (r.message) toast(r.message);
      state.follow = true;
      if (text.startsWith("/team") || text.startsWith("/reload")) { const s = await fetchState(); if (s) setState(s); }
      await refreshTranscript(a.name, true);
    } catch (e) { toast(e.message); }
  }


  /** The composer button sends; with nothing typed while the agent works, it stops the agent. */
  function renderSend() {
    const a = current();
    const stop = !!(a && a.running && !el.input.value.trim());
    el.send.textContent = stop ? "Stop" : "Send";
    el.send.classList.toggle("stop", stop);
    el.send.disabled = !a || (!stop && !el.input.value.trim());
  }

  let toastTimer;
  let shareIndex = null;
  function openShare(i) {
    shareIndex = i;
    $("#share-result").replaceChildren();
    $("#share-publish").disabled = false; $("#share-publish").textContent = "Publish";
    $("#share").showModal();
  }
  async function publishShare() {
    const b = $("#share-publish"), out = $("#share-result");
    b.disabled = true; b.textContent = "Publishing…"; out.replaceChildren();
    try {
      const r = await api("/api/export", { agent: state.selected, index: shareIndex, steps: $("#share-steps").checked });
      const a = document.createElement("a"); a.href = r.url; a.textContent = r.url; a.target = "_blank"; a.rel = "noopener";
      const copy = document.createElement("button"); copy.className = "secondary"; copy.textContent = "Copy link";
      copy.onclick = () => navigator.clipboard.writeText(r.url).then(() => { copy.textContent = "Copied"; }, () => toast("could not copy"));
      const note = document.createElement("p"); note.className = "muted small"; note.textContent = "Published. A new page can take a minute to appear.";
      out.append(a, copy, note);
      b.textContent = "Published";
    } catch (e) {
      out.textContent = e.message; b.disabled = false; b.textContent = "Publish";
    }
  }

  function toast(text) {
    el.toast.textContent = text; el.toast.classList.remove("hidden");
    clearTimeout(toastTimer); toastTimer = setTimeout(() => el.toast.classList.add("hidden"), 4000);
  }

  async function abort() {
    const a = current(); if (!a) return;
    const now = Date.now();
    if (now - state.abortArmedAt > 3000) { state.abortArmedAt = now; toast("press Esc again to abort"); return; }
    state.abortArmedAt = 0;
    await api(`/api/abort/${encodeURIComponent(a.name)}`).catch((e) => toast(e.message));
    renderHeader();
  }

  // -------------------------------------------------------------- commands
  function openPalette(filter = "") {
    el.palette.showModal(); el.paletteInput.value = filter; renderPalette(filter); el.paletteInput.focus();
  }
  function renderPalette(filter) {
    const items = state.commands.filter((c) => c.command.startsWith(filter));
    el.paletteList.innerHTML = "";
    items.forEach((c, i) => {
      const li = document.createElement("li"); if (i === 0) li.classList.add("active");
      const a = document.createElement("span"); a.className = "cmd"; a.textContent = c.command;
      const h = document.createElement("span"); h.className = "muted"; h.textContent = c.help.slice(c.command.length).trim();
      li.append(a, h);
      li.onclick = () => { el.palette.close(); el.input.value = c.command + " "; el.input.focus(); };
      el.paletteList.appendChild(li);
    });
    el.paletteList.dataset.first = items[0]?.command || "";
  }

  // ---------------------------------------------------------------- teams
  let teamCards = [];
  function teamCard(t) {
    const card = document.createElement("article");
    card.className = "team-card" + (t.loaded ? " loaded" : "");
    card.dataset.id = t.id;
    const hay = [t.id, t.title, t.kind, t.years, t.creators, t.leader, t.leader_alias, ...t.members.flatMap((m) => [m.name, m.alias, m.role])].join(" ").toLowerCase();
    card.dataset.text = hay;
    const head = document.createElement("header");
    head.innerHTML = `<h3>${escapeHtml(t.title)}</h3><span class="badge">${t.count} agents</span>${t.loaded ? '<span class="badge loaded-badge">Loaded</span>' : ""}`;
    const src = document.createElement("div"); src.className = "source muted";
    src.textContent = [(t.kind || "").replace(/_/g, " "), t.years, t.creators].filter(Boolean).join(", ");
    const mission = document.createElement("p"); mission.className = "mission"; mission.textContent = t.mission || t.setting;
    const people = document.createElement("div"); people.className = "people";
    const chip = (display, realName, role, archetype, isLeader, avatar, agent) => {
      const c = document.createElement("span"); c.className = "chip" + (isLeader ? " leader" : "");
      c.innerHTML = `<span><b>${escapeHtml(display)}</b> <span class="role">${escapeHtml(role)}</span></span>`;
      // Try the stored photo for this agent; avatarEl falls back to the emoji.
      if (avatar || agent) c.prepend(avatarEl({ name: agent || realName || display, avatar, avatar_image: agent ? `v=${photoVersion}` : "" }, 22));
      c.title = [realName && realName !== display ? realName : "", archetype].filter(Boolean).join("\n");
      return c;
    };
    people.appendChild(chip(t.leader_alias || t.leader, t.leader_alias ? t.leader : "", "leader", "", true, t.leader_avatar, t.leader_agent));
    for (const m of t.members) people.appendChild(chip(m.alias || m.name, m.alias ? m.name : "", m.role, m.archetype, false, m.avatar, m.agent));
    const more = document.createElement("details");
    more.innerHTML = `<summary>About the team</summary>
      ${t.setting ? `<p><b>Setting.</b> ${escapeHtml(t.setting)}</p>` : ""}
      ${t.leader_style ? `<p><b>How ${escapeHtml(t.leader_alias || t.leader)} leads.</b> ${escapeHtml(t.leader_style)}</p>` : ""}
      ${t.dynamics ? `<p><b>Dynamics.</b> ${escapeHtml(t.dynamics)}</p>` : ""}
      ${t.notes ? `<p class="muted"><b>Good for.</b> ${escapeHtml(t.notes)}</p>` : ""}`;
    const foot = document.createElement("footer");
    const btn = document.createElement("button"); btn.className = "secondary";
    btn.textContent = t.loaded ? "Restart team" : "Load team";
    btn.onclick = async (e) => { e.stopPropagation(); await loadTeam(t.id); };
    const photos = document.createElement("button"); photos.className = "secondary btn-photos"; photos.dataset.team = t.id;
    photos.textContent = "Find photos";
    photos.title = `Search the web for a portrait of each ${t.title} character and use them as avatars`;
    photos.onclick = (e) => { e.stopPropagation(); api("/api/avatars/find", { team: t.id }).catch((err) => toast(err.message)); };
    const mono = document.createElement("span"); mono.className = "muted small"; mono.textContent = t.id;
    foot.append(btn, photos, mono);
    card.append(head, src, mission, people, more, foot);
    card.onclick = (e) => { if (e.target.tagName !== "SUMMARY" && !more.contains(e.target)) more.open = !more.open; };
    return card;
  }

  async function loadTeam(id) {
    el.teams.close();
    await submit(`/team ${id}`);
    const s = await fetchState();
    if (s) setState(s);
    // Open the dialogue with the team's leader.
    const leader = s?.team?.leader_agent;
    if (leader && state.agents.some((a) => a.name === leader)) await select(leader);
    else await refreshTranscript(state.selected, true);
  }
  function renderTeamGrid(filter = "") {
    const f = filter.trim().toLowerCase();
    const shown = teamCards.filter((t) => !f || t.dataset.text.includes(f));
    for (const c of teamCards) c.classList.toggle("hidden", !shown.includes(c));
    el.teamFilterCount.textContent = `${shown.length} of ${teamCards.length} teams`;
  }
  let photoVersion = Date.now(); // bumped when a search finishes, so cards reload photos
  async function refreshTeamCards() {
    try {
      const { teams } = await api("/api/teams", undefined, "GET");
      photoVersion = Date.now();
      el.teamGrid.innerHTML = "";
      teamCards = teams.map(teamCard);
      el.teamGrid.append(...teamCards);
      renderTeamGrid(el.teamFilter.value);
      renderAvatarsButton();
    } catch (e) { toast(e.message); }
  }
  async function openTeams() {
    await refreshTeamCards();
    el.teams.showModal();
    if (!touch) el.teamFilter.focus(); // on a phone the keyboard would cover the cards
  }

  // ------------------------------------------------ completions ("/" menu)
  const suggest = { items: [], active: 0, open: false };
  function closeSuggest() { suggest.open = false; el.suggest.classList.add("hidden"); }
  function acceptSuggestion(i) {
    const it = suggest.items[i]; if (!it) return;
    el.input.value = it.insert + " ";
    closeSuggest();
    el.input.focus();
  }
  function renderSuggest() {
    const items = suggest.items;
    el.suggest.innerHTML = "";
    items.forEach((it, i) => {
      const d = document.createElement("div"); d.className = "item" + (i === suggest.active ? " active" : ""); d.setAttribute("role", "option");
      const c = document.createElement("span"); c.className = "cmd"; c.textContent = it.cmd;
      const h = document.createElement("span"); h.className = "desc"; h.textContent = it.desc;
      d.append(c, h);
      d.onclick = () => acceptSuggestion(i);
      el.suggest.appendChild(d);
    });
    if (items.length) {
      const hint = document.createElement("div"); hint.className = "hint";
      hint.textContent = "↑/↓ choose · Tab or Enter accept · Esc close";
      el.suggest.appendChild(hint);
      el.suggest.classList.remove("hidden");
      suggest.open = true;
    } else closeSuggest();
  }
  function updateSuggest() {
    const a = current();
    const text = el.input.value;
    if (!a || !text.startsWith("/") || el.input.selectionStart !== text.length) { closeSuggest(); return; }
    const firstSpace = text.indexOf(" ");
    if (firstSpace === -1) {
      suggest.items = state.commands.filter((c) => c.command.startsWith(text)).map((c) => ({ cmd: c.command, desc: c.help.slice(c.command.length).trim(), insert: c.command }));
    } else if (text.startsWith("/to ")) {
      const prefix = text.slice(4);
      suggest.items = state.agents.filter((x) => x.name.startsWith(prefix)).map((x) => ({ cmd: "/to " + x.name, desc: `hand a task to ${x.name}${x.running ? " (busy: queued)" : ""}`, insert: "/to " + x.name }));
    } else if (text.startsWith("/team ") && !text.endsWith(" ")) {
      // Team ids are fetched on demand; show the hint until loaded.
      suggest.items = (state.teamIds || []).filter((id) => id.startsWith(text.slice(6))).map((id) => ({ cmd: "/team " + id, desc: "load this preset team", insert: "/team " + id }));
      if (!state.teamIds) api("/api/teams", undefined, "GET").then(({ teams }) => { state.teamIds = teams.map((t) => t.id); if (text.startsWith("/team ")) updateSuggest(); }).catch(() => {});
    } else { closeSuggest(); return; }
    suggest.active = 0;
    renderSuggest();
  }
  function suggestKey(e) {
    if (!suggest.open) return false;
    if (e.key === "ArrowDown") { e.preventDefault(); suggest.active = (suggest.active + 1) % suggest.items.length; renderSuggest(); return true; }
    if (e.key === "ArrowUp") { e.preventDefault(); suggest.active = (suggest.active - 1 + suggest.items.length) % suggest.items.length; renderSuggest(); return true; }
    if (e.key === "Tab" || e.key === "Enter") { e.preventDefault(); acceptSuggestion(suggest.active); return true; }
    if (e.key === "Escape") { e.preventDefault(); closeSuggest(); return true; }
    return false;
  }

  // ---------------------------------------------------------------- events
  function connect() {
    const es = new EventSource("/api/events");
    es.addEventListener("status", (e) => { const p = JSON.parse(e.data); state.agents = leaderFirst(p.agents); renderSidebar(); renderHeader(); renderCounts(); });
    es.addEventListener("agent", (e) => { const p = JSON.parse(e.data); scheduleRefresh(p.agent); });
    es.addEventListener("toast", (e) => toast(JSON.parse(e.data).text));
    es.addEventListener("chat", (e) => { state.chat = JSON.parse(e.data).chat; renderChatTitle(); });
    es.addEventListener("wizard", (e) => { state.wizard = JSON.parse(e.data).step; if (el.wizard.open) renderWizard(); else if (state.wizard.step === "done") { openWizard(); } });
    es.addEventListener("avatars", (e) => {
      const j = JSON.parse(e.data).job; state.avatars = j;
      if (j.stage === "done") { toast(`${j.team}: found ${j.found} photo${j.found === 1 ? "" : "s"}${j.failed.length ? `, ${j.failed.length} failed` : ""}`); setStateApi(); if (el.teams.open) refreshTeamCards(); }
      else if (j.stage === "failed") toast(`Photo search failed: ${j.message}`);
      renderAvatarsButton();
    });
    es.addEventListener("select", async (e) => { const a = JSON.parse(e.data).agent; if (state.agents.some((x) => x.name === a)) await select(a); });
    es.addEventListener("reset", async () => { const s = await fetchState(); if (!s) return; setState(s); state.transcripts.clear(); await refreshTranscript(state.selected, true); });
    es.onerror = () => setTimeout(connect, 1000);
  }

  // ------------------------------------------------------------------ keys
  el.input.addEventListener("keydown", (e) => {
    const a = current(); if (!a) return;
    const meta = e.ctrlKey || e.metaKey;
    if (!meta && !e.altKey && suggestKey(e)) return;
    // On a touch keyboard Enter makes a new line; the Send button sends.
    if (e.key === "Enter" && !e.shiftKey && !(touch && !meta && !e.altKey)) {
      e.preventDefault();
      if (meta && e.altKey) return;
      submit(el.input.value, e.ctrlKey || e.altKey);
      if (!el.input.value.startsWith("/")) el.input.value = "";
      el.input.style.height = "auto"; renderSend();
      return;
    }
    if (e.key === "Tab") { e.preventDefault(); nextUnread(); return; }
    if (e.key === "Escape") { e.preventDefault(); abort(); return; }
    if (e.altKey && (e.key === "ArrowUp" || e.key === "ArrowDown")) { e.preventDefault(); nextAgent(e.key === "ArrowUp" ? -1 : 1); return; }
    if ((e.ctrlKey || e.metaKey) && (e.key === "k" || e.key === "p" || e.key === "n")) {
      e.preventDefault();
      if (e.key === "k") openPalette(); else nextAgent(e.key === "p" ? -1 : 1);
      return;
    }
    if ((e.key === "ArrowUp" || e.key === "ArrowDown") && (e.ctrlKey || !el.input.value.includes("\n"))) {
      const h = state.history[a.name] || [];
      if (!h.length || el.input.value.includes("\n")) return;
      e.preventDefault();
      let pos = state.historyPos[a.name] ?? h.length;
      pos = e.key === "ArrowUp" ? Math.max(0, pos - 1) : Math.min(h.length, pos + 1);
      state.historyPos[a.name] = pos;
      el.input.value = h[pos] ?? "";
    }
  });
  el.input.addEventListener("input", () => { el.input.style.height = "auto"; el.input.style.height = Math.min(200, el.input.scrollHeight) + "px"; updateSuggest(); renderSend(); });
  el.send.form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const a = current(); if (!a) return;
    if (el.send.classList.contains("stop")) { await api(`/api/abort/${encodeURIComponent(a.name)}`).catch((err) => toast(err.message)); renderHeader(); return; }
    submit(el.input.value);
    if (!el.input.value.startsWith("/")) el.input.value = "";
    el.input.style.height = "auto"; renderSend(); el.input.focus();
  });
  el.input.addEventListener("click", updateSuggest);
  // Narrow layout: Chats / Teams / Help live behind the Menu button.
  const sidebar = $("#sidebar"), menuBtn = $("#btn-menu");
  const setMenu = (open) => { sidebar.classList.toggle("menu-open", open); menuBtn.setAttribute("aria-expanded", String(open)); };
  menuBtn.addEventListener("click", (e) => { e.stopPropagation(); setMenu(!sidebar.classList.contains("menu-open")); });
  document.addEventListener("click", () => setMenu(false));
  if (matchMedia("(max-width: 720px)").matches) el.input.placeholder = "Message";
  document.addEventListener("click", (e) => { if (suggest.open && !el.suggest.contains(e.target) && e.target !== el.input) closeSuggest(); });

  el.chat.addEventListener("scroll", () => { state.follow = el.chat.scrollHeight - el.chat.scrollTop - el.chat.clientHeight < 40; });

  $("#btn-help").onclick = () => el.help.showModal();
  $("#btn-chats").onclick = openChats;
  $("#chats-close").onclick = () => el.chats.close();
  $("#share-close").onclick = () => $("#share").close();
  $("#share-publish").onclick = publishShare;
  $("#share-preview").onclick = () => window.open(`/api/export/${encodeURIComponent(state.selected)}/${shareIndex}?steps=${$("#share-steps").checked}`, "_blank");
  $("#btn-new-chat").onclick = newChat;
  $("#help-close").onclick = () => el.help.close();
  $("#btn-teams").onclick = openTeams;
  $("#btn-wizard").onclick = openWizard;
  $("#wizard-close").onclick = () => { el.wizard.close(); const w = state.wizard; if (w && !["idle", "done", "confirming"].includes(w.step)) api("/api/wizard/cancel", {}).catch(() => {}); };
  $("#teams-close").onclick = () => el.teams.close();
  el.teamFilter.addEventListener("input", () => renderTeamGrid(el.teamFilter.value));
  el.teamFilter.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); const first = teamCards.find((c) => !c.classList.contains("hidden")); if (first) loadTeam(first.dataset.id || first.querySelector("footer .small").textContent); } });
  el.palette.addEventListener("keydown", (e) => {
    if (e.key === "Escape") { el.palette.close(); return; }
    if (e.key === "Enter") {
      e.preventDefault();
      const first = el.paletteList.dataset.first;
      if (first) { el.palette.close(); el.input.value = first + " "; el.input.focus(); }
    }
  });
  el.paletteInput.addEventListener("input", () => renderPalette(el.paletteInput.value.trim()));

  document.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key === "k" && !el.palette.open) { e.preventDefault(); openPalette(); }
    if (document.activeElement !== el.input && !el.palette.open && !el.help.open && !el.teams.open && e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) el.input.focus();
  });

  // ------------------------------------------------------------------ boot
  (async () => {
    setState(await api("/api/state", undefined, "GET"));
    stateSeq++;
    connect();
    if (state.selected) await refreshTranscript(state.selected, true);
    if (!touch) el.input.focus();
  })();
})();
