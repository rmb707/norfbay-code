// Videos in a conversation: only those near the visible part are in memory, and nothing jumps when one comes or goes.
import { DatabaseSync } from "node:sqlite";
import { writeFileSync } from "node:fs";
import { join } from "node:path";

export const options = { projects: 1, threads: 1 };

/** Three seconds of one color, 64 by 36 pixels. */
const CLIP = "GkXfo59ChoEBQveBAULygQRC84EIQoKEd2VibUKHgQJChYECGFOAZwEAAAAAAAJQEU2bdLpNu4tTq4QVSalmU6yBoU27i1OrhBZUrmtTrIHGTbuMU6uEElTDZ1OsggEiTbuMU6uEHFO7a1OsggI67AEAAAAAAABZAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAVSalmoCrXsYMPQkBNgIRMYXZmV0GETGF2ZkSJiECncAAAAAAAFlSua9euAQAAAAAAAE7XgQFzxYgAAAAAAAAAAZyBACK1nIN1bmSIgQCGhVZfVlA4g4EBI+ODhB3NZQDgkLCBQLqBJJqBAlWwhFW5gQFV7oEA7AEAAAAAAAACAAASVMNn0HNzzWPAi2PFiAAAAAAAAAABZ8iYRaOHRU5DT0RFUkSHi0xhdmMgbGlidnB4Z8ihRaOIRFVSQVRJT05Eh5MwMDowMDowMy4wMDAwMDAwMDAAH0O2dUC954EAo8CBAACAUAMAnQEqQAAkAABHCIWFiIWEiAICAnWqA/gCBwjg/fQmzy4A/vtol/89M15g/yc//bkf7cj/bkf/tsIAo5aBAfQA0QEAARAQABgAGFgv9AAIjAAAo5aBA+gA0QEAARAQABgAGFgv9AAIjAAAo5aBBdwA0QEAARAQABgAGFgv9AAIjAAAo5aBB9AA0QEAARAQABgAGFgv9AAIjAAAo5aBCcQA0QEAARAQABgAGFgv9AAIjAAAHFO7a5G7j7OBALeK94EB8YIBd/CBAw==";

export default async function ({ sandbox, chrome, check }) {
  const { project, threads: [thread] } = sandbox.projects[0];
  const clip = join(project.workspace_root, "clip.webm");
  writeFileSync(clip, Buffer.from(CLIP, "base64"));
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { timeout: 15_000 });
  const epoch = db.prepare("SELECT id FROM epochs WHERE project_id=? ORDER BY epoch_number DESC").get(project.id).id;
  const add = db.prepare("INSERT INTO timeline_items (id, project_id, epoch_id, thread_id, role, content, metadata_json, tokens_in, tokens_out, created_at) VALUES (?,?,?,?,?,?,'{}',0,0,?)");
  const start = Date.parse("2026-03-05T09:00:00Z");
  const filler = "Some words about the scene and its light that wrap over a line or two.\n\n".repeat(30);
  for (let i = 0; i < 12; i++) add.run(`row-${i}`, project.id, epoch, thread.id, i % 2 ? "assistant" : "user", i % 2 ? `Clip ${i}\n\n![Clip ${i}](${clip})\n\n${filler}` : "Another one", new Date(start + i * 1000).toISOString());
  db.close();

  const page = await chrome.page(sandbox.base);
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  const videos = "[...document.querySelectorAll('[data-timeline-scroll] video')]";
  const loaded = `${videos}.filter((video) => video.readyState > 0).length`;
  await page.until(`${videos}.length === 6`);
  await page.settled();
  check("a clip far from the visible part isn't loaded", (await page.ev(loaded)) < 3, await page.ev(loaded));

  const first = `${videos}[0]`;
  await page.ev(`${first}.scrollIntoView({ block: "center" })`);
  check("one that comes near is", await page.until(`${first}.readyState > 0`));
  await page.settled();
  const height = await page.ev(`${first}.offsetHeight`);
  await page.ev(`(async () => { ${first}.currentTime = 1.5; await new Promise((done) => setTimeout(done, 300)); })()`);
  await page.ev("(() => { const el = document.querySelector('[data-timeline-scroll]'); el.scrollTop = el.scrollHeight; })()");
  check("and is let go when it is far away again", await page.until(`${first}.readyState === 0 && !${first}.hasAttribute("src")`));
  check("its place stays as tall", (await page.ev(`${first}.offsetHeight`)) === height, [height, await page.ev(`${first}.offsetHeight`)]);
  check("it is not called broken", await page.ev(`!document.body.innerText.includes("couldn't be shown")`));
  await page.ev(`${first}.scrollIntoView({ block: "center" })`);
  check("back in view it is where it was", await page.until(`${first}.readyState > 0 && Math.abs(${first}.currentTime - 1.5) < 0.2`), await page.ev(`${first}.currentTime`));

  await page.ev(`(() => { ${first}.muted = true; ${first}.loop = true; return ${first}.play(); })()`);
  await page.ev("(() => { const el = document.querySelector('[data-timeline-scroll]'); el.scrollTop = el.scrollHeight; })()");
  await page.settled();
  await page.ev("new Promise((done) => setTimeout(done, 500))");
  check("one that plays goes on", await page.ev(`!${first}.paused && ${first}.readyState > 0`));
  await page.ev(`${first}.pause()`);
  check("until it is paused", await page.until(`!${first}.hasAttribute("src")`));
  check("no page errors", page.errors.length === 0, page.errors);
}
