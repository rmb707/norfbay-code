// Every theme keeps text readable (WCAG AA), every control has a name, dialogs hold the focus and give it
// back, replies are announced, and the page still works at 200% zoom.
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { poll, trainOwnModels } from "../helpers.mjs";

export const options = { projects: 2, threads: 3, messages: 6, router: true };

const THEMES = ["obsidian", "light", "midnight", "graphite", "t3-rose"];

/** Runs in the page: the text whose contrast with what is painted behind it is too low. */
const faintText = `(()=>{
  const canvas=new OffscreenCanvas(1,1).getContext('2d',{willReadFrequently:true}),seen=new Map();
  const rgba=(c)=>{if(!seen.has(c)){canvas.clearRect(0,0,1,1);canvas.fillStyle=c;canvas.fillRect(0,0,1,1);const d=canvas.getImageData(0,0,1,1).data;seen.set(c,[d[0],d[1],d[2],d[3]/255])}return seen.get(c)};
  const over=(f,b)=>[0,1,2].map(i=>f[i]*f[3]+b[i]*(1-f[3])).concat(1);
  const lum=(c)=>{const [r,g,b]=c.map(v=>(v/=255)<=.04045?v/12.92:((v+.055)/1.055)**2.4);return .2126*r+.7152*g+.0722*b};
  const out=[];
  const walk=document.createTreeWalker(document.body,NodeFilter.SHOW_TEXT);
  for(let n;(n=walk.nextNode());){
    const e=n.parentElement;
    if(!n.data.trim()||e.closest('[aria-hidden=true],:disabled,script,style,svg')||!e.checkVisibility({opacityProperty:true,visibilityProperty:true}))continue;
    const range=document.createRange();range.selectNodeContents(n);const box=range.getBoundingClientRect();
    if(!box.width||box.right<0||box.bottom<0||box.x>innerWidth||box.y>innerHeight)continue;
    if(document.querySelector('[aria-modal=true]')&&!e.closest('[aria-modal=true]'))continue;
    const chain=[];for(let a=e;a;a=a.parentElement)chain.push(getComputedStyle(a));
    if(chain.some(s=>s.backgroundImage!=='none'&&s.backgroundClip==='text'))continue;
    let back=[0,0,0,0];
    for(const s of chain.toReversed())back=back[3]||rgba(s.backgroundColor)[3]===1?over(rgba(s.backgroundColor),back):back;
    let color=rgba(chain[0].color);color=[...color.slice(0,3),color[3]*chain.reduce((a,s)=>a*s.opacity,1)];
    const [x,y]=[lum(over(color,back)),lum(back)].sort((a,b)=>b-a),ratio=(x+.05)/(y+.05);
    const size=parseFloat(chain[0].fontSize),large=size>=24||(size>=18.66&&chain[0].fontWeight>=700);
    if(ratio<(large?3:4.5)-.02)out.push(n.data.trim().slice(0,30)+' '+ratio.toFixed(2));
  }
  return [...new Set(out)]})()`;

/** Runs in the page: visible controls a screen reader can't name. */
const nameless = `[...document.querySelectorAll('button,a[href],input:not([type=hidden]),select,textarea,[role=button],[role=switch],[role=tab],[role=menuitem],[role=separator][tabindex]')]
  .filter(e=>e.checkVisibility()&&!e.closest('[aria-hidden=true]'))
  .filter(e=>!(e.getAttribute('aria-label')||e.getAttribute('aria-labelledby')||e.innerText?.trim()||e.title||e.placeholder||e.labels?.length||e.querySelector('img[alt]:not([alt=""]),svg[aria-label]')))
  .map(e=>e.outerHTML.slice(0,140))`;

export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const home = `/?project=${project.id}&thread=${threads[0].id}`;
  trainOwnModels(sandbox);
  // Before anything asks which models there are: the daemon gives everyone the same list for ten seconds.
  sandbox.model.models.push({ id: "Acme-30b-Tuned", object: "model", context_length: 131_072 });
  await sandbox.api("PUT", "/api/favorite-models", { provider_id: "fleet-local", model: "Acme-30b-Tuned", favorite: true });
  const page = await chrome.page(sandbox.base);
  await page.goto(home);
  const modal = "document.querySelector('[data-settings-modal]')";
  const faint = {}, unnamed = new Set();
  const look = async (where) => {
    await page.settled();
    await page.ev("document.head.append(Object.assign(document.createElement('style'),{id:'still',textContent:'*,::before,::after{transition:none!important;animation:none!important}'}))");
    for (const html of await page.ev(nameless)) unnamed.add(`${where}: ${html}`);
    for (const theme of THEMES) {
      const found = await page.ev(`document.documentElement.dataset.theme=${JSON.stringify(theme)},${faintText}`);
      if (found.length) faint[`${where} ${theme}`] = found.slice(0, 6);
    }
    await page.ev("document.documentElement.dataset.theme='obsidian',document.getElementById('still').remove()");
  };

  await page.goto(`${home}&panel=diff`);
  await page.until("document.querySelector('[data-diff-line-comment-btn]')");
  await look("changes");
  sandbox.model.models.push({ id: "Acme-30b-Tuned", object: "model", context_length: 131_072 });
  // The daemon gives the same list to everyone who asks within ten seconds.
  await poll(async () => (await sandbox.api("GET", "/api/providers/fleet-local/models")).models.some(({ id }) => id === "Acme-30b-Tuned"), 15_000);
  await sandbox.api("PUT", "/api/favorite-models", { provider_id: "fleet-local", model: "Acme-30b-Tuned", favorite: true });
  await page.goto(home);
  await look("chat");
  await page.click("[data-model-picker-trigger]");
  await page.until("document.querySelector('[data-model-row] [data-own-model]')");
  await look("favorite models");
  await page.click("[data-model-option='Acme-30b-Tuned']");
  await page.until("document.querySelector('[data-model-picker-trigger] [data-own-model]')");
  await page.click("[data-model-picker-trigger]");
  await page.click("[data-model-provider='fleet-local']");
  await page.until("document.querySelectorAll('[data-model-row]').length > 2");
  await look("models");
  await page.key("Tab");
  check("Tab goes from the search on, and the star of the row in use can be reached", await page.until("(document.activeElement.focus(),[...document.querySelectorAll('[data-model-star]')].filter(e=>e.tabIndex===0).length===1)"));
  await page.key("Escape");
  await page.until("!document.querySelector('[data-model-picker-dialog]')");
  await page.key("k", "m");
  await page.until("document.querySelector('[role=dialog] input')");
  await look("palette");
  await page.key("Escape");
  await page.until("!document.querySelector('[role=dialog]')");
  await page.settled();
  await page.ev("document.querySelector('[aria-label=\"Add a project\"]').focus()");
  await page.key("Enter");
  await page.until("document.querySelector('[role=dialog]')?.contains(document.activeElement)");
  await look("new project");
  await page.key("Escape");
  check("a dialog that starts in a field returns the focus too", await page.until("document.activeElement?.ariaLabel==='Add a project'"));
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { timeout: 15_000 });
  db.exec("PRAGMA busy_timeout=5000");
  db.prepare("UPDATE timeline_items SET content=? WHERE thread_id=? AND role='assistant'").run('```html-preview\n<title>Two layouts</title><button style="height:90px">Before and after</button>\n```', threads[1].id);
  db.close();
  await page.goto(`/?project=${project.id}&thread=${threads[1].id}`);
  await page.until("document.querySelector('[data-comment-on-demo]')");
  await page.click("[data-comment-on-demo]");
  await page.until("document.querySelector('[data-pointing]')");
  await look("pointing at a demo");
  await page.key("Escape");
  await page.click("[data-open-large]");
  await page.until("document.querySelector('[role=dialog] [aria-label=Comment]')");
  await page.click("[role=dialog] [aria-label=Comment]");
  await page.until("document.querySelector('[role=dialog] [data-point-bar]')");
  await look("pointing in the large window");
  await page.key("Escape");
  await page.key("Escape");
  await page.until("!document.querySelector('[role=dialog]')");
  await page.key(",", "m");
  await page.until(modal);
  for (const id of ["appearance", "providers", "privacy", "tailscale", "updates"]) {
    await page.click(`[data-settings-tab="${id}"]`);
    await look(id);
  }
  check("text is readable in every theme", !Object.keys(faint).length, Object.keys(faint).length ? faint : "");
  check("every control has a name", !unnamed.size, unnamed.size ? [...unnamed].slice(0, 6) : "");

  // Focus
  let inside = true;
  for (let i = 0; i < 25; i++) { await page.key("Tab", i % 3 ? "" : "s"); inside &&= await page.ev(`${modal}.contains(document.activeElement)`); }
  check("Tab stays inside an open dialog", inside);
  await page.key("Escape");
  await page.until(`!${modal}`);
  await page.ev("document.querySelector('.nb-composer-input').focus()");
  await page.key(",", "m");
  await page.until(modal);
  await page.key("Escape");
  check("closing it returns the focus", await page.until("document.activeElement?.matches('.nb-composer-input')"));

  // Announcements
  await page.click(".nb-composer-input");
  await page.type("Change the header");
  await page.key("Enter");
  check("a finished reply is announced", await page.until("[...document.querySelectorAll('[aria-live],[role=status],[role=log]')].some(e=>/repl|finished|done/i.test(e.innerText)&&e.innerText.length<200)", 10_000));

  // Reduced motion
  await page.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  await page.key(",", "m");
  await page.until(modal);
  check("with reduced motion nothing slides or fades", await page.ev("!document.getAnimations().some(a=>a.animationName!=='spin')"));
  await page.key("Escape");
  await page.until(`!${modal}`);

  // 200% zoom of a 1440 px window leaves 720 px.
  await page.send("Emulation.setDeviceMetricsOverride", { width: 720, height: 450, deviceScaleFactor: 2, mobile: false });
  const wide = [];
  const fits = async (where) => { await page.settled(); if (await page.ev("document.documentElement.scrollWidth>innerWidth")) wide.push(where); };
  await fits("chat");
  await page.key(",", "m");
  await page.until(modal);
  await fits("settings");
  check("at 200% zoom nothing is cut off sideways", !wide.length && await page.ev(`(()=>{const b=${modal}.getBoundingClientRect();return b.x>=0&&b.right<=innerWidth&&b.y>=0&&b.bottom<=innerHeight})()`), wide);

  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto("/");
  await phone.settled();
  const lost = await phone.ev("[...document.querySelectorAll('.nb-composer-shell button')].filter(b=>{const r=b.getBoundingClientRect();return r.width&&(r.left<0||r.right>innerWidth)}).map(b=>b.ariaLabel||b.innerText)");
  check("on a phone every button of the message box is on the screen", !lost.length && await phone.ev("!!document.querySelector('[aria-label=\"Send\"]')"), lost);
  check("nothing is logged as an error", !page.errors.length, page.errors.slice(0, 3));
}
