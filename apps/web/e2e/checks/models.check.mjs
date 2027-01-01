// Both ends of a conversation use the same viewer. No model can ask for another resource.
import { createHash } from "node:crypto";
import { copyFileSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { IcosahedronGeometry, Mesh } from "three";
import { OBJExporter } from "three/addons/exporters/OBJExporter.js";
import { STLExporter } from "three/addons/exporters/STLExporter.js";
import { connect, patient } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 1, threads: 4, messages: 2, opensPages: false };

function fixtures(dir) {
  const mesh = new Mesh(new IcosahedronGeometry());
  const positions = mesh.geometry.attributes.position;
  const bin = Buffer.from(positions.array.buffer);
  const doc = {
    asset: { version: "2.0" }, scenes: [{ nodes: [0] }], nodes: [{ mesh: 0 }],
    meshes: [{ primitives: [{ attributes: { POSITION: 0 } }] }],
    accessors: [{ bufferView: 0, componentType: 5126, count: positions.count, type: "VEC3", min: [-1,-1,-1], max: [1,1,1] }],
    bufferViews: [{ buffer: 0, byteLength: bin.length }], buffers: [{ byteLength: bin.length }],
  };
  const json = JSON.stringify(doc);
  const chunk = Buffer.from(json.padEnd(Math.ceil(json.length / 4) * 4));
  const words = (...values) => Buffer.from(new Uint32Array(values).buffer);
  const file = join(dir, "Faceted shape.GLB");
  writeFileSync(file, Buffer.concat([words(0x46546c67, 2, 28 + chunk.length + bin.length, chunk.length, 0x4e4f534a), chunk, words(bin.length, 0x004e4942), bin]));
  doc.buffers[0].uri = `data:application/octet-stream;base64,${bin.toString("base64")}`;
  writeFileSync(join(dir, "embedded.gltf"), JSON.stringify(doc));
  doc.buffers[0].uri = "/api/should-never-load.bin";
  writeFileSync(join(dir, "outside.gltf"), JSON.stringify(doc));
  writeFileSync(join(dir, "shape.stl"), new STLExporter().parse(mesh));
  writeFileSync(join(dir, "broken.glb"), "incomplete");
  return { file, obj: new OBJExporter().parse(mesh) };
}

/** How long a model may take to appear. Without a graphics card a single frame can take many seconds. */
const DRAWS = 20_000;
const CARD = "[data-inline-model]";
const CANVAS = `document.querySelector("${CARD} canvas")`;
const POINT = '[aria-label="Comment on a point"]';
const words = "document.querySelector('[data-composer-shell] textarea').value";
const saved = "localStorage.getItem('nb-model-points:v1')";
const row = (number) => `document.querySelector('[data-model-point="${number}"]')`;

/** A model on the page of a thread, ready to be turned. */
async function openModel(page, address) {
  await page.goto(address);
  const ready = await page.until(`${CANVAS}?.tabIndex === 0`, DRAWS);
  await page.ev(`${CANVAS}.scrollIntoView({block:'center'})`);
  await page.settled();
  return ready;
}

/** A place in the picture, from 0 to 1 across and down. */
const spotIn = (page, across, down) => page.ev(`(({x,y,width,height})=>({x:x+width*${across},y:y+height*${down}}))(${CANVAS}.getBoundingClientRect())`);

async function press(page, across, down, dx = 0) {
  const { x, y } = await spotIn(page, across, down);
  for (const [type, by] of [["mousePressed", 0], ...(dx ? [["mouseMoved", dx]] : []), ["mouseReleased", dx]]) {
    await page.send("Input.dispatchMouseEvent", { type, button: "left", clickCount: 1, x: x + by, y });
  }
  await page.settled();
}

/** Whether two pictures show the same. Without a graphics card Chrome can go on changing a pixel by one colour step, for minutes
 *  on a slow computer, which nobody sees. */
const same = (page, one, other) => one === other || page.ev(`(async () => {
  const [a, b] = await Promise.all(${JSON.stringify([one, other])}.map(async (png) => {
    const picture = await createImageBitmap(new Blob([Uint8Array.from(atob(png), (letter) => letter.charCodeAt(0))], { type: "image/png" }));
    const canvas = new OffscreenCanvas(picture.width, picture.height).getContext("2d");
    canvas.drawImage(picture, 0, 0);
    return canvas.getImageData(0, 0, picture.width, picture.height).data;
  }));
  return a.length === b.length && a.every((value, at) => Math.abs(value - b[at]) <= 1);
})()`);

/** The model as it is drawn, without the words over it. Chrome on Linux smooths those words differently while the model has the
 *  focus, so they are hidden. The picture counts once two in a row are the same. */
async function picture(page, clip) {
  await page.ev(`document.head.insertAdjacentHTML("beforeend", "<style id=wordless>${CARD} canvas ~ [role=status]{visibility:hidden}</style>")`);
  let last, data, isStill = false;
  // Without a graphics card a single frame of the model can take longer than several pictures of the page.
  for (const end = Date.now() + patient(20_000); Date.now() < end && !isStill; ) {
    last = data;
    await page.settled();
    ({ data } = await page.send("Page.captureScreenshot", { format: "png", clip }));
    isStill = !!last && await same(page, last, data);
  }
  await page.ev("document.getElementById('wordless').remove()");
  if (!isStill) throw new Error("the picture of the model never stood still");
  return data;
}

/** The picture of the model in the middle of the window. */
async function look(page) {
  await page.ev(`(document.activeElement?.blur(),${CANVAS}.scrollIntoView({block:'center'}))`);
  await page.settled();
  const clip = await page.ev(`(({x,y,width,height})=>({x:x+16,y:y+16,width:width-32,height:height-32,scale:1}))(${CANVAS}.getBoundingClientRect())`);
  return picture(page, clip);
}

/** A comment on a point of the model goes into the message, and the point can be found again while the file is the same. */
async function points({ page, check, address, id, file }) {
  const sent = () => page.requests.filter(({ method, url }) => method === "POST" && url.includes(id) && /message|turn|send/.test(url)).length;
  check("a model to comment on", await openModel(page, address));
  await page.click(POINT);
  await press(page, 0.5, 0.5, 60);
  check("turning the model places no point", !(await page.ev("!!document.querySelector('[data-model-note]')")));
  await press(page, 0.02, 0.05);
  check("beside the model there is nothing to comment on", await page.ev(`document.querySelector('${CARD}').innerText.includes("Choose a point on it") && !document.querySelector('[data-model-note]')`));
  await press(page, 0.52, 0.45);
  check("a press on the model asks for the comment", await page.until("document.activeElement?.matches('[data-model-note] textarea')"));
  await page.type("Make this face flatter.");
  check("nothing is kept or written before it is added", (await page.ev(`${words} === '' && ${saved} === null`)));
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "model-point.jpg"));
  await page.click("[data-model-note] [data-diff-comment-submit]");
  const text = (await page.until(`${words}.includes("flatter")`)) ? await page.ev(words) : "";
  const at = /at x (\S+), y (\S+), z (\S+) in/.exec(text)?.slice(1).map(Number) ?? [];
  const away = Math.hypot(...at);
  // The shape has its corners at 1, and the middle of its faces at 0.795.
  check("the message names the file, its version and a place on the surface", text.startsWith(`Point 1 on the 3D model \`${file}\``) && away > 0.79 && away < 1.001 && text.includes(createHash("sha256").update(readFileSync(file)).digest("hex").slice(0, 12)), text);
  check("nothing is sent by itself", sent() === 0);

  const pinned = await look(page);
  await press(page, 0.5, 0.5, 90);
  await page.click('[aria-label="Zoom out"]');
  check("the view can move on", !(await same(page, pinned, await look(page))));
  await page.click('[data-model-point="1"] button');
  check("a point brings its view back", await same(page, pinned, await look(page)));
  check("going back changes no words", text === await page.ev(words));

  // Without a mouse.
  await page.ev(`document.querySelector('${POINT}').focus()`);
  await page.key("Enter");
  check("the keyboard goes to the model", await page.ev(`document.activeElement === ${CANVAS}`));
  await page.key("ArrowRight", "s");
  check("Shift and an arrow move the cross", await page.ev("document.querySelector('[data-model-aim]').style.left === '54%'"));
  await page.key("Enter");
  check("Enter places a point", await page.until("document.activeElement?.matches('[data-model-note] textarea')"));
  await page.type("Never mind");
  await page.key("Escape");
  check("Escape leaves nothing behind", await page.ev(`!document.querySelector('[data-model-note]') && !${row(2)} && ${words} === ${JSON.stringify(text)} && document.activeElement === ${CANVAS}`));

  check("the point is there after a reload", await openModel(page, address) && await page.ev(`!!${row(1)} && !${row(1)}.querySelector('button').disabled && !!document.querySelector('[data-model-mark="1"]')`));
  await page.click('[data-model-point="1"] button');
  check("and still brings its view back", await same(page, pinned, await look(page)));

  const before = readFileSync(file);
  const changed = Buffer.from(before);
  changed.writeFloatLE(changed.readFloatLE(changed.length - 12) * 0.5, changed.length - 12);
  writeFileSync(file, changed);
  await openModel(page, address);
  check("a changed file keeps the comment, but shows no place for it", await page.ev(`${row(1)}.querySelector('button').disabled && ${row(1)}.innerText.includes("changed since") && ${row(1)}.innerText.includes("flatter") && !document.querySelector('[data-model-mark]')`));
  check("a changed file changes no words", text === await page.ev(words));
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "model-changed.jpg"));
  writeFileSync(file, before);
  await openModel(page, address);
  check("the same file again has its point again", await page.ev(`!${row(1)}.querySelector('button').disabled`));

  await page.click('[aria-label="Remove point 1"]');
  check("removing a point leaves the message alone", await page.ev(`!${row(1)} && ${words} === ${JSON.stringify(text)}`));
  for (const broken of [{ [id]: 5 }, { [id]: [null, { path: file }, { id: "a", path: file, revision: "b", part: "", note: "Broken", number: 1, at: ["x", 0, 0], normal: [0, 0, 1], eye: [0, 0, 1] }] }]) {
    await page.ev(`localStorage.setItem('nb-model-points:v1', ${JSON.stringify(JSON.stringify(broken))})`);
    check("damaged points are left out", await openModel(page, address) && !(await page.ev("!!document.querySelector('[data-model-point]')")));
  }
  await page.click(POINT);
  await press(page, 0.5, 0.5);
  await page.until("!!document.querySelector('[data-model-note] textarea')");
  await page.type("After the damage");
  await page.key("Enter", "c");
  check("a new one gets a number that the message doesn't have yet", await page.until(`!!${row(2)} && ${words}.includes("Point 2 on the 3D model")`) && !(await page.ev(`!!${row(1)}`)));

}

async function pointsOnPhone({ phone, check, address }) {
  check("a model on a phone", await openModel(phone, address));
  await phone.click(POINT);
  await phone.click(`${CARD} canvas`);
  check("a tap places a point", await phone.until("!!document.querySelector('[data-model-note] textarea')"));
  await phone.type("Rounder here, please, so that it is comfortable to hold in one hand");
  if (process.env.E2E_SHOTS) await phone.shot(join(process.env.E2E_SHOTS, "model-phone-comment.jpg"));
  await phone.click("[data-model-note] [data-diff-comment-submit]");
  check("the phone writes it into the message", await phone.until(`${words}.includes("comfortable")`));
  await phone.ev(`(document.activeElement?.blur(),document.querySelector('${CARD}').scrollIntoView({block:'center'}))`);
  await phone.settled();
  if (process.env.E2E_SHOTS) await phone.shot(join(process.env.E2E_SHOTS, "model-phone.jpg"));
  const small = await phone.ev(`[...document.querySelectorAll('${CARD} [aria-label="Comment on a point"], ${CARD} li button')].map(b=>b.getBoundingClientRect()).filter(b=>b.width<44||b.height<44).length`);
  check("fingers can reach everything, and nothing sticks out", small === 0 && await phone.ev(`document.querySelector('${CARD}').scrollWidth <= document.querySelector('${CARD}').clientWidth && document.documentElement.scrollWidth <= innerWidth`), { small });
}

export default async function ({ sandbox, chrome, check }) {
  const { dir, project, threads: [thread, other, third] } = sandbox.projects[0];
  const { file, obj } = fixtures(dir);
  const mcp = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home });
  let markdown;
  try {
    const { data, text } = await mcp.call("nb_post_media", { path: file, caption: "Faceted shape" });
    check("a local GLB gives an inline embed", data?.mime === "model/gltf-binary" && data.markdown.startsWith("![Faceted shape]"), data ? "" : text);
    markdown = data.markdown;
  } finally {
    mcp.close();
  }
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"));
  const reply = db.prepare("UPDATE timeline_items SET content=? WHERE thread_id=? AND role='assistant'");
  reply.run(markdown, thread.id);
  const own = join(dir, "bracket.glb");
  copyFileSync(file, own);
  reply.run("![Bracket](bracket.glb)", third.id);
  reply.run(["[Shape](shape.stl)", "![Embedded](embedded.gltf)", "![Outside](outside.gltf)", "![Broken](broken.glb)", "![Remote](https://example.invalid/model.glb)"].join("\n\n"), other.id);
  db.close();

  const page = await chrome.page(sandbox.base);
  const at = (id) => `/?project=${project.id}&thread=${id}`;
  const canvas = 'document.querySelector("[data-inline-model] canvas")';
  await page.goto(at(thread.id));
  check("the reply is interactive", await page.until(`${canvas}?.tabIndex === 0`, DRAWS), page.errors);
  await page.ev(`${canvas}.scrollIntoView({block:'center'})`);
  await page.settled();
  // Compare the rendered pixels inside the rounded corners and focus ring. A keyboard reset leaves the ring visible.
  const clip = await page.ev(`(({x,y,width,height})=>({x:x+16,y:y+16,width:width-32,height:height-32,scale:1}))(${canvas}.getBoundingClientRect())`);
  const pixels = () => picture(page, clip);
  const before = await pixels();
  const x = clip.x + clip.width / 2, y = clip.y + clip.height / 2;
  for (const [type, dx] of [["mousePressed", 0], ["mouseMoved", 70], ["mouseReleased", 70]]) {
    await page.send("Input.dispatchMouseEvent", { type, button: "left", x: x + dx, y });
  }
  await page.settled();
  check("dragging rotates the visible model", !(await same(page, before, await pixels())));
  await page.click('[data-inline-model] [aria-label="Reset view"]');
  check("reset restores the same view", await same(page, before, await pixels()));
  await page.click('[data-inline-model] [aria-label="Zoom in"]');
  check("zoom changes the visible model", !(await same(page, before, await pixels())));
  await page.ev(`${canvas}.focus()`);
  await page.key("Home");
  check("Home resets it from the keyboard", await same(page, before, await pixels()));
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "thread-model.jpg"));

  await page.ev(`(() => {
    const input = document.querySelector('[data-composer-shell] input[type=file]');
    const files = new DataTransfer();
    files.items.add(new File([${JSON.stringify(obj)}], "shape.obj"));
    input.files = files.files;
    input.dispatchEvent(new Event("change", { bubbles: true }));
  })()`);
  check("the composer accepts OBJ", await page.until("document.querySelector('[data-composer-attachment]:not([aria-busy])')"));
  await page.click("[data-send-button]");
  check("the sent attachment renders", await page.until("document.querySelector('[data-inline-model][data-file-link$=\".obj\"] canvas')?.tabIndex === 0", DRAWS));

  await page.goto(at(other.id));
  for (const [file, expected] of [["shape.stl", "Drag to rotate"], ["embedded.gltf", "Drag to rotate"], ["outside.gltf", "other files"], ["broken.glb", "Try again"]]) {
    const card = `document.querySelector('[data-inline-model][data-file-link$="${file}"]')`;
    await page.ev(`${card}?.scrollIntoView({block:'center'})`);
    check(file, await page.until(`${card}?.innerText.includes("${expected}")`, DRAWS), await page.ev(`${card}?.innerText`));
  }
  copyFileSync(file, join(dir, "broken.glb"));
  const broken = '[data-inline-model][data-file-link$="broken.glb"]';
  await page.ev(`document.querySelector('${broken}').scrollIntoView({block:'center'})`);
  await page.click(`${broken} [role=status] button`);
  check("retry reads the repaired file", await page.until(`document.querySelector('${broken} canvas')?.tabIndex === 0`, DRAWS));
  check("remote models stay links", await page.ev("!!document.querySelector('a[data-remote-media]')"));
  check("no external resources are requested", !page.requests.some(({ url }) => /should-never-load|example\.invalid/.test(url)));

  await points({ page, check, address: at(third.id), id: third.id, file: own });
  // Opened only now: a page behind another one draws nothing.
  const phone = await chrome.page(sandbox.base, "phone", { theme: "light" });
  await pointsOnPhone({ phone, check, address: at(third.id) });
  const errors = [...page.errors, ...phone.errors];
  check("no uncaught errors", errors.length === 0, errors.slice(0, 3));
}
