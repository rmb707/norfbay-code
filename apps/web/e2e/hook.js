// Lets a test feed events to the app as if the daemon had sent them, and records what React redraws.
(() => { const W = window.WebSocket; const socks = [];
  window.WebSocket = class extends W { constructor(...a) { super(...a); if (String(a[0]).includes("/api/events/ws")) socks.push(this); } };
  window.__emit = (thread_id, event, project_id) => { const open = socks.filter((s) => s.readyState === 1 && s.onmessage); for (const s of open) s.onmessage(new MessageEvent("message", { data: JSON.stringify({ thread_id, project_id, event }) })); return open.length; };
  const P = (window.__prof = { on: false, commits: 0, ms: 0, by: {} });
  const nm = (f) => { const t = f.type; return typeof t === "function" ? t.displayName || t.name : t && typeof t === "object" ? t.displayName || t.type?.displayName || t.type?.name || t.render?.name : null; };
  const self = (f) => { let d = f.actualDuration || 0; for (let c = f.child; c; c = c.sibling) if (c.alternate === null || c.actualStartTime !== c.alternate?.actualStartTime) d -= c.actualDuration || 0; return Math.max(0, d); };
  const walk = (f, prev) => { for (; f; f = f.sibling) { const a = f.alternate; if (a && f === a) continue; const did = !a || (f.flags & 1); const n = nm(f); if (n && did && [0, 1, 11, 14, 15].includes(f.tag)) { const r = (P.by[n] ??= { n: 0, ms: 0 }); r.n++; r.ms += self(f); } if (!a || f.child !== a.child) walk(f.child); } };
  window.__REACT_DEVTOOLS_GLOBAL_HOOK__ = { supportsFiber: true, renderers: new Map(), inject() { return 1; }, onScheduleFiberRoot() {}, onCommitFiberUnmount() {}, onPostCommitFiberRoot() {}, onCommitFiberRoot(_i, root) { if (!P.on) return; P.commits++; P.ms += root.current.actualDuration || 0; walk(root.current.child); } };
  window.__long = []; try { new PerformanceObserver((l) => { for (const e of l.getEntries()) window.__long.push(Math.round(e.duration)); }).observe({ type: "longtask", buffered: true }); } catch {}
})();
