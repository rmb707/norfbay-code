// Called on an element, in the page's own world: only there can the marks of React, Vue and others be seen.
function trace() {
  const places = [], names = [];
  let component;
  const parents = function* (el) { for (; el; el = el.parentElement ?? el.getRootNode().host) yield el; };
  const line = (text) => { const [, file, line, column] = /^(.+?):(\d+)(?::(\d+))?/.exec(text ?? "") ?? []; if (file) places.push({ file, line: +line, column: +(column ?? 1) }); };
  const named = (name) => { if (/^[A-Z]\w\w/.test(name ?? "") && names.length < 4 && names.at(-1) !== name) names.push(name); };
  const baseName = (file) => file?.split("/").pop().replace(/\.\w+$/, "");

  // Several tools write the place right into the page.
  for (const el of parents(this)) {
    const data = el.dataset ?? {};
    if (data.astroSourceFile) line(`${data.astroSourceFile}:${data.astroSourceLoc ?? 1}`);
    else if (data.inspectorRelativePath) line(`${data.inspectorRelativePath}:${data.inspectorLine ?? 1}:${data.inspectorColumn ?? 1}`);
    else line(data.vInspector ?? data.inspPath ?? data.tsdSource ?? data.lovId ?? data.sourceLoc);
    const svelte = el.__svelte_meta?.loc;
    if (svelte) { places.push({ file: svelte.file, line: svelte.line, column: svelte.column + 1 }); named(baseName(svelte.file)); }
    if (places.length) break;
  }

  for (const el of parents(this)) {
    const key = Object.keys(el).find((name) => /^__react(Fiber|InternalInstance)\$/.test(name));
    if (!key) continue;
    // From the element to the components that made it. Those of a server have other names for the same things.
    for (let made = el[key], steps = 0; made && steps < 30 && places.length < 12; steps++, made = made._debugOwner ?? made.owner ?? made.return) {
      const source = made._debugSource, stack = (made._debugStack ?? made.debugStack)?.stack;
      if (source) places.push({ file: source.fileName, line: source.lineNumber, column: source.columnNumber ?? 1 });
      if (stack) places.push({ stack });
      const type = made.type?.render ?? made.type?.type ?? made.type;
      if (typeof type === "function") component ??= type;
      named(type?.displayName ?? made.type?.displayName ?? type?.name ?? made.name);
    }
    break;
  }

  for (const el of parents(this)) {
    let vue = el.__vueParentComponent ?? el.__vue__;
    if (!vue) continue;
    for (let steps = 0; vue && steps < 12; steps++, vue = vue.parent ?? vue.$parent) {
      const type = vue.type ?? vue.$options ?? {};
      if (type.__file) places.push({ file: type.__file });
      named(type.__name ?? type.name ?? baseName(type.__file));
    }
    break;
  }
  return { found: JSON.stringify({ places, names }), component };
}
