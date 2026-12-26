// Both ends of a conversation use the same viewer. No model can ask for another resource.
import { copyFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { IcosahedronGeometry, Mesh } from "three";
import { OBJExporter } from "three/addons/exporters/OBJExporter.js";
import { STLExporter } from "three/addons/exporters/STLExporter.js";
import { connect } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 1, threads: 3, messages: 2 };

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

export default async function ({ sandbox, chrome, check }) {
  const { dir, project, threads: [thread, other] } = sandbox.projects[0];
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
  reply.run(["[Shape](shape.stl)", "![Embedded](embedded.gltf)", "![Outside](outside.gltf)", "![Broken](broken.glb)", "![Remote](https://example.invalid/model.glb)"].join("\n\n"), other.id);
  db.close();

  const page = await chrome.page(sandbox.base);
  const at = (id) => `/?project=${project.id}&thread=${id}`;
  const canvas = 'document.querySelector("[data-inline-model] canvas")';
  await page.goto(at(thread.id));
  check("the reply is interactive", await page.until(`${canvas}?.tabIndex === 0`, 15000), page.errors);
  await page.ev(`${canvas}.scrollIntoView({block:'center'})`);
  await page.settled();
  // Compare the model itself: inside the rounded corners and focus ring, and above the caption, whose letters the ring redraws a shade off.
  const clip = await page.ev(`(({x,y,width,height})=>({x:x+16,y:y+16,width:width-32,height:height-80,scale:1}))(${canvas}.getBoundingClientRect())`);
  const pixels = async () => {
    await page.settled();
    return (await page.send("Page.captureScreenshot", { format: "png", clip })).data;
  };
  const before = await pixels();
  const x = clip.x + clip.width / 2, y = clip.y + clip.height / 2;
  for (const [type, dx] of [["mousePressed", 0], ["mouseMoved", 70], ["mouseReleased", 70]]) {
    await page.send("Input.dispatchMouseEvent", { type, button: "left", x: x + dx, y });
  }
  await page.settled();
  check("dragging rotates the visible model", before !== await pixels());
  await page.click('[data-inline-model] [aria-label="Reset view"]');
  check("reset restores the same view", before === await pixels());
  await page.click('[data-inline-model] [aria-label="Zoom in"]');
  check("zoom changes the visible model", before !== await pixels());
  await page.ev(`${canvas}.focus()`);
  await page.key("Home");
  check("Home resets it from the keyboard", before === await pixels());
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
  check("the sent attachment renders", await page.until("document.querySelector('[data-inline-model][data-file-link$=\".obj\"] canvas')?.tabIndex === 0"));

  await page.goto(at(other.id));
  for (const [file, expected] of [["shape.stl", "Drag to rotate"], ["embedded.gltf", "Drag to rotate"], ["outside.gltf", "other files"], ["broken.glb", "Try again"]]) {
    const card = `document.querySelector('[data-inline-model][data-file-link$="${file}"]')`;
    await page.ev(`${card}?.scrollIntoView({block:'center'})`);
    check(file, await page.until(`${card}?.innerText.includes("${expected}")`), await page.ev(`${card}?.innerText`));
  }
  copyFileSync(file, join(dir, "broken.glb"));
  const broken = '[data-inline-model][data-file-link$="broken.glb"]';
  await page.ev(`document.querySelector('${broken}').scrollIntoView({block:'center'})`);
  await page.click(`${broken} [role=status] button`);
  check("retry reads the repaired file", await page.until(`document.querySelector('${broken} canvas')?.tabIndex === 0`));
  check("remote models stay links", await page.ev("!!document.querySelector('a[data-remote-media]')"));
  check("no external resources are requested", !page.requests.some(({ url }) => /should-never-load|example\.invalid/.test(url)));
  check("no uncaught errors", page.errors.length === 0, page.errors.slice(0, 3));
}
