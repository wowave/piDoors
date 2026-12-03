// Headless smoke test of the web GUI page. Needs jsdom (`npm i jsdom` in a temp
// dir, run with NODE_PATH pointing there) and a running `pidoors gui` on port 7391.
// Opens the teams dialog, switches team, prints the sidebar names before/after.
// Usage: node scripts/gui_smoke.mjs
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
class ES { constructor() { this.l = {}; } addEventListener(t, f) { (this.l[t] ||= []).push(f); } emit(t, d) { (this.l[t] || []).forEach((f) => f({ data: JSON.stringify(d) })); } close() {} }
w.EventSource = ES;
const errs = []; w.addEventListener("error", (e) => errs.push(e.message));
w.HTMLDialogElement.prototype.showModal = function () { this.open = true; };
w.HTMLDialogElement.prototype.close = function () { this.open = false; };
w.eval(appjs);
await new Promise((r) => setTimeout(r, 500));
const names = () => [...w.document.querySelectorAll("#agents li .name")].map((n) => n.textContent);
console.log("initial:", names());
// Load a team through the same path the dialog uses.
w.document.querySelector("#btn-teams").onclick();
await new Promise((r) => setTimeout(r, 800));
const cards = [...w.document.querySelectorAll(".team-card")];
console.log("cards:", cards.length, cards.map((c) => c.querySelector("h3").textContent).join(" | "));
const target = cards.find((c) => c.dataset.id === "the_crows");
const log = [];
const rs = setInterval(() => log.push(`li=${w.document.querySelectorAll("#agents li").length} hidden=${w.document.querySelectorAll("#agents li.hidden").length}`), 100);
target.querySelector("button.primary").onclick({ stopPropagation() {} });
await new Promise((r) => setTimeout(r, 2500));
clearInterval(rs); console.log("timeline:", log.join(" "));
console.log("after team switch:", names().join(","));
console.log("selected:", w.document.querySelector("#chat-name").textContent, "| team:", w.document.querySelector("#team-info").textContent.slice(0, 60));
if (errs.length) console.log("errors:", errs);
