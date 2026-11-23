/* pidors web GUI. Vanilla JS, one SSE stream, markdown via marked. */
(() => {
  "use strict";
  const $ = (sel) => document.querySelector(sel);
  const el = {
    agents: $("#agents"), chat: $("#chat"), name: $("#chat-name"), state: $("#chat-state"),
    usage: $("#chat-usage"), input: $("#input"), prompt: $("#prompt-label"), toast: $("#toast"),
    status: $("#statusbar"), counts: $("#counts"), version: $("#pi-version"),
    help: $("#help"), helpText: $("#help-text"), palette: $("#palette"), paletteInput: $("#palette-input"),
    paletteList: $("#palette-list"), teams: $("#teams"), teamList: $("#team-list"), suggest: $("#suggest"),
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

  function setState(s) {
    state.agents = s.agents; state.commands = s.commands; state.helpText = s.help;
    el.version.textContent = "pi " + s.pi_version;
    el.helpText.textContent = s.help;
    if (!state.selected || !state.agents.some((a) => a.name === state.selected)) {
      state.selected = (state.agents[0] || {}).name || null;
    }
    renderSidebar(); renderHeader(); renderCounts();
  }

  /** A triangular prism carrying `text` on all three faces (see CSS). */
  function makePrism(text) {
    const tilt = document.createElement("span"); tilt.className = "prism-tilt";
    const inner = document.createElement("span"); inner.className = "prism-tilt-inner";
    const prism = document.createElement("span"); prism.className = "prism";
    for (let k = 0; k < 3; k++) {
      const f = document.createElement("span"); f.className = "face"; f.textContent = text;
      prism.appendChild(f);
    }
    inner.appendChild(prism); tilt.appendChild(inner);
    return tilt;
  }

  /** Show `text`, or a spinning prism of it when `running`. Only touches the DOM
   *  when the mode changes, so the animation never restarts mid-spin. */
  function setNameWithPrism(slot, text, running) {
    const hasPrism = slot.firstElementChild?.classList.contains("prism-tilt") ?? false;
    if (running && !hasPrism) { slot.replaceChildren(makePrism(text)); }
    else if (!running && hasPrism) slot.textContent = text;
    else if (!running && slot.textContent !== text) slot.textContent = text;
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
        li.onclick = () => select(a.name);
        byName.delete(a.name);
      }
      if (el.agents.children[i] !== li) el.agents.insertBefore(li, el.agents.children[i] ?? null);
      li.classList.toggle("selected", a.name === state.selected);
      setNameWithPrism(li.querySelector(".name"), a.name, a.running);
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
    el.name.classList.toggle("running", !!a.running);
    setNameWithPrism(el.name, a.name, a.running);
    const stateText = a.running ? "⟳ running" : a.started ? "idle" : "not started";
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
    el.prompt.textContent = `${a.name} ›`;
    document.title = `${a.name} · pidors`;
  }

  function renderCounts() {
    const running = state.agents.filter((a) => a.running).length;
    const started = state.agents.filter((a) => a.started).length;
    el.counts.textContent = `${state.agents.length} agents · ${started} started · ${running} running`;
    el.status.textContent = "Enter send · Ctrl+Enter steer · Esc Esc abort · Alt+↑/↓ agents · Tab unread · /help";
  }

  async function select(name) {
    state.selected = name; state.follow = true; state.abortArmedAt = 0;
    const a = current(); if (a) a.unread = false;
    await api(`/api/select/${encodeURIComponent(name)}`).catch(() => {});
    renderSidebar(); renderHeader();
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
    try { return marked.parse(text, { breaks: true, gfm: true }); } catch { return escapeHtml(text); }
  }

  function escapeHtml(s) { return s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c])); }

  function renderChat(blocks, expanded, structureChanged) {
    const atBottom = el.chat.scrollHeight - el.chat.scrollTop - el.chat.clientHeight < 40;
    const inner = document.createElement("div"); inner.className = "inner";
    blocks.forEach((b, i) => inner.appendChild(renderBlock(b, i, expanded)));
    el.chat.replaceChildren(inner);
    if (state.follow || atBottom || structureChanged) el.chat.scrollTop = el.chat.scrollHeight;
  }

  function renderBlock(b, i, expanded) {
    const d = document.createElement("div");
    d.className = "block " + b.type;
    d.dataset.key = `${b.type}:${i}:${b.id || ""}`;
    switch (b.type) {
      case "user":
        d.textContent = b.text; break;
      case "assistant": {
        const m = document.createElement("div"); m.className = "md"; m.innerHTML = md(b.text);
        d.appendChild(m); if (b.streaming) d.classList.add("streaming"); break;
      }
      case "thinking": {
        const lines = b.text.split("\n").filter((l) => l.trim()).length;
        const head = document.createElement("span"); head.className = "head";
        head.textContent = `${firstLine(b.text).slice(0, 160)}${lines > 1 ? `  · ${lines} thoughts, click to expand` : ""}`;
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
        const glyph = { running: "⏳", ok: "✅", error: "❌", skipped: "⏭️" }[b.status] || "•";
        head.innerHTML = `${glyph} ${escapeHtml(b.name)} <span class="args">${escapeHtml(b.args)}</span>` +
          (b.duration_ms != null ? ` <span class="dur">— ${fmtDuration(b.duration_ms)}</span>` : "");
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
      if (text.startsWith("/team") || text.startsWith("/reload")) setState(await api("/api/state", undefined, "GET"));
      await refreshTranscript(a.name, true);
    } catch (e) { toast(e.message); }
  }


  let toastTimer;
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

  async function openTeams() {
    try {
      const { teams } = await api("/api/teams", undefined, "GET");
      el.teamList.innerHTML = "";
      for (const t of teams) {
        const li = document.createElement("li");
        const title = document.createElement("span"); title.className = "title"; title.textContent = t.id;
        const sub = document.createElement("span"); sub.className = "muted"; sub.textContent = `${t.title} · ${t.count} agents, led by ${t.leader}`;
        li.append(title, sub);
        if (t.loaded) { const m = document.createElement("span"); m.className = "loaded"; m.textContent = "● loaded"; li.appendChild(m); }
        li.onclick = async () => { el.teams.close(); await submit(`/team ${t.id}`); setState(await api("/api/state", undefined, "GET")); await refreshTranscript(state.selected, true); };
        el.teamList.appendChild(li);
      }
    } catch (e) { toast(e.message); }
    el.teams.showModal();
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
    es.addEventListener("status", (e) => { const p = JSON.parse(e.data); state.agents = p.agents; renderSidebar(); renderHeader(); renderCounts(); });
    es.addEventListener("agent", (e) => { const p = JSON.parse(e.data); scheduleRefresh(p.agent); });
    es.addEventListener("toast", (e) => toast(JSON.parse(e.data).text));
    es.addEventListener("reset", async () => { setState(await api("/api/state", undefined, "GET")); state.transcripts.clear(); await refreshTranscript(state.selected, true); });
    es.onerror = () => setTimeout(connect, 1000);
  }

  // ------------------------------------------------------------------ keys
  el.input.addEventListener("keydown", (e) => {
    const a = current(); if (!a) return;
    const meta = e.ctrlKey || e.metaKey;
    if (!meta && !e.altKey && suggestKey(e)) return;
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      if (meta && e.altKey) return;
      submit(el.input.value, e.ctrlKey || e.altKey);
      if (!el.input.value.startsWith("/")) el.input.value = "";
      el.input.style.height = "auto";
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
  el.input.addEventListener("input", () => { el.input.style.height = "auto"; el.input.style.height = Math.min(200, el.input.scrollHeight) + "px"; updateSuggest(); });
  el.input.addEventListener("click", updateSuggest);
  document.addEventListener("click", (e) => { if (suggest.open && !el.suggest.contains(e.target) && e.target !== el.input) closeSuggest(); });

  el.chat.addEventListener("scroll", () => { state.follow = el.chat.scrollHeight - el.chat.scrollTop - el.chat.clientHeight < 40; });

  $("#btn-help").onclick = () => el.help.showModal();
  $("#help-close").onclick = () => el.help.close();
  $("#btn-teams").onclick = openTeams;
  $("#teams-close").onclick = () => el.teams.close();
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
    connect();
    if (state.selected) await refreshTranscript(state.selected, true);
    el.input.focus();
  })();
})();
