// Counts DOM mutations in the sidebar while an agent runs (needs jsdom and a
// `pidoors gui` on :7391). A healthy run shows ~8 mutations (state changes only);
// hundreds per second mean the list is being rebuilt on every event.
// Measure what changes in the sidebar while an agent runs, against a live server.
import { JSDOM } from "jsdom";
const base = "http://127.0.0.1:7391";
const html = await (await fetch(base + "/")).text();
const appjs = await (await fetch(base + "/app.js")).text();
const marked = await (await fetch(base + "/marked.min.js")).text();
const dom = new JSDOM(html, { runScripts: "outside-only", url: base, pretendToBeVisual: true });
const w = dom.window;
w.eval(marked);
const realFetch = globalThis.fetch;
w.fetch = (p, o) => realFetch(typeof p === "string" && p.startsWith("/") ? base + p : p, o);
class ES { constructor() { this.l = {}; } addEventListener(t, f) { (this.l[t] ||= []).push(f); } emit(t, d) { (this.l[t] || []).forEach((f) => f({ data: JSON.stringify(d) })); } }
let es; w.EventSource = class extends ES { constructor() { super(); es = this; } };
w.HTMLDialogElement.prototype.showModal = function () { this.open = true; };
w.HTMLDialogElement.prototype.close = function () { this.open = false; };
const appjs2 = appjs;
w.eval(appjs2);
await new Promise((r) => setTimeout(r, 500));

// Real SSE → page.
const res = await realFetch(base + "/api/events"); const reader = res.body.getReader(); const dec = new TextDecoder();
let buf = "";
(async () => { for (;;) { const { value, done } = await reader.read(); if (done) break; buf += dec.decode(value, { stream: true }); let i; while ((i = buf.indexOf("\n\n")) >= 0) { const chunk = buf.slice(0, i); buf = buf.slice(i + 2); const ev = chunk.match(/^event: (\w+)/m)?.[1]; const data = chunk.match(/^data: (.*)$/m)?.[1]; if (ev && data) { try { es.emit(ev, JSON.parse(data)); } catch {} } } } })();

const t0 = Date.now();
const log = [];
const started = { v: false };
new w.MutationObserver((ms) => { if (!started.v) return; for (const m of ms) log.push({ t: Date.now() - t0, type: m.type, tg: `${m.target.nodeName}.${m.target.className || m.target.id}`, attr: m.attributeName || "", add: m.addedNodes.length, rem: m.removedNodes.length }); }).observe(w.document.querySelector("#agents"), { subtree: true, childList: true, attributes: true });

const st = await (await realFetch(base + "/api/state")).json();
const leader = st.team.leader_agent;
const inp = w.document.querySelector("#input");
[...w.document.querySelectorAll("#agents li")].find((li) => li.dataset.name === leader).onclick();
await new Promise((r) => setTimeout(r, 300));
inp.value = "Use web search to find the current version of Node.js, then reply in one sentence with the source.";
started.v = true; w.__dbg = true;
inp.dispatchEvent(new w.KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
await new Promise((r) => setTimeout(r, 60000));

const buckets = {};
for (const m of log) { const k = `${m.type} ${m.tg} ${m.attr} add=${m.add} rem=${m.rem}`; buckets[k] = (buckets[k] || 0) + 1; }
console.log(`sidebar mutations in 60s: ${log.length}`);
for (const [k, v] of Object.entries(buckets).sort((a, b) => b[1] - a[1]).slice(0, 12)) console.log(`${String(v).padStart(5)}  ${k}`);
process.exit(0);
