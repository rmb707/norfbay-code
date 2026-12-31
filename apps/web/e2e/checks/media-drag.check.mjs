// Outbound media drag-and-drop across video, image, audio, 3D model, HTML, and FileView in both web and desktop modes.
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { IcosahedronGeometry, Mesh } from "three";

export const options = { projects: 1, threads: 2, messages: 2 };

// 64x36 0.5s VP9-in-MP4 clip (decodes in every Chromium build without proprietary codecs).
const MP4_B64 =
  "AAAAHGZ0eXBpc29tAAACAGlzb21pc28ybXA0MQAAA0dtb292AAAAbG12aGQAAAAAAAAAAAAAAAAAAAPoAAACCAABAAABAAAAAAAAAAAAAAAAAQAAAAAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAACAAACcXRyYWsAAABcdGtoZAAAAAMAAAAAAAAAAAAAAAEAAAAAAAACCAAAAAAAAAAAAAAAAAAAAAAAAQAAAAAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAEAAAAAAQAAAACQAAAAAACRlZHRzAAAAHGVsc3QAAAAAAAAAAQAAAggAAAAAAAEAAAAAAeltZGlhAAAAIG1kaGQAAAAAAAAAAAAAAAAAADIAAAAaAFXEAAAAAAAtaGRscgAAAAAAAAAAdmlkZQAAAAAAAAAAAAAAAFZpZGVvSGFuZGxlcgAAAAGUbWluZgAAABR2bWhkAAAAAQAAAAAAAAAAAAAAJGRpbmYAAAAcZHJlZgAAAAAAAAABAAAADHVybCAAAAABAAABVHN0YmwAAACoc3RzZAAAAAAAAAABAAAAmHZwMDkAAAAAAAAAAQAAAAAAAAAAAAAAAAAAAAAAQAAkAEgAAABIAAAAAAAAAAEYTGF2YzYzLjI0LjEwMCBsaWJ2cHgtdnA5AAAAAAAAAAAY//8AAAAUdnBjQwEAAAAACoICAgIAAAAAAApmaWVsAQAAAAAQcGFzcAAAAAEAAAABAAAAFGJ0cnQAAAAAAAANSAAAAAAAAAAYc3R0cwAAAAAAAAABAAAADQAAAgAAAAAUc3RzcwAAAAAAAAABAAAAAQAAABxzdHNjAAAAAAAAAAEAAAABAAAADQAAAAEAAABIc3RzegAAAAAAAAAAAAAADQAAACkAAAAPAAAADwAAAA8AAAAPAAAADwAAAA8AAAAPAAAADwAAAA8AAAAPAAAADwAAAA8AAAAUc3RjbwAAAAAAAAABAAADcwAAAGJ1ZHRhAAAAWm1ldGEAAAAAAAAAIWhkbHIAAAAAAAAAAG1kaXJhcHBsAAAAAAAAAAAAAAAALWlsc3QAAAAlqXRvbwAAAB1kYXRhAAAAAQAAAABMYXZmNjMuMTYuMTAwAAAACGZyZWUAAADlbWRhdIJJg0IAA/ACNgA4JBwYSgAAMGAAABO/+WIAAj////7GwH////91VQAAhgBAkpwAUAAAAyAAAFRwhgBAkpwATuAAAyAAAFRwhgBAkpwAUAAAAyAAAFRwhgBAkpwATUAAAyAAAFRwhgBAkpwAUAAAAyAAAFRwhgBAkpwATuAAAyAAAFRwhgBAkpwAUAAAAyAAAFRwhgBAkpwASiAAAyAAAFRwhgBAkpwAUAAAAyAAAFRwhgDAkpwASiAAAyAAAFRwhgBAkpwAUAAAAyAAAFRwhgBAkpwATUAAAyAAAFRw";

// 160x90 gradient teal PNG so visual proof screenshots show a clear preview card.
const PNG_B64 =
  "iVBORw0KGgoAAAANSUhEUgAAAKAAAABaCAIAAACwpMoFAAAJvUlEQVR42u3RWRKCgGEA0ByiKiIgggoqoCguyI2a7m3SvU3SJl2SNlvbC3Gx/jnvDA4z7wbvB3/wf+PHDHMsEGCJECtEiJFgjRQbZMixxQ57FChxwBEnVKjR4IwLWlxxQ4c7HnjihR5vDPjBFPztwf87fswwxwIBlgixQoQYCdZIsUGGHFvssEeBEgcccUKFGg3OuKDFFTd0uOOBJ17o8caAKfjrg/9n/JhhjgUCLBFihQgxEqyRYoMMObbYYY8CJQ444oQKNRqccUGLK27ocMcDT7zQ440BU/DXB/9+/JhhjgUCLBFihQgxEqyRYoMMObbYYY8CJQ444oQKNRqccUGLK27ocMcDT7zQ440BU/DXB/9u/JhhjgUCLBFihQgxEqyRYoMMObbYYY8CJQ444oQKNRqccUGLK27ocMcDT7zQ440BU/DXB/92/JhhjgUCLBFihQgxEqyRYoMMObbYYY8CJQ444oQKNRqccUGLK27ocMcDT7zQ440BU/DXB/9m/JhhjgUCLBFihQgxEqyRYoMMObbYYY8CJQ444oQKNRqccUGLK27ocMcDT7zQ440BU/DXB/96/JhhjgUCLBFihQgxEqyRYoMMObbYYY8CJQ444oQKNRqccUGLK27ocMcDT7zQ440BU/DXB//3+DHDHAsEWCLEChFiJFgjxQYZcmyxwx4FShxwxAkVajQ444IWV9zQ4Y4HnnihxxsDpuCvD/6v8WOGORYIsESIFSLESLBGig0y5Nhihz0KlDjgiBMq1GhwxgUtrrihwx0PPPFCjzcGTMFfH/yr8WOGORYIsESIFSLESLBGig0y5Nhihz0KlDjgiBMq1GhwxgUtrrihwx0PPPFCjzcGTMFfH/zL8WOGORYIsESIFSLESLBGig0y5Nhihz0KlDjgiBMq1GhwxgUtrrihwx0PPPFCjzcGTMFfH/yf48cMcywQYIkQK0SIkWCNFBtkyLHFDnsUKHHAESdUqNHgjAtaXHFDhzseeOKFHm8MmIK/Pvg/xo8Z5lggwBIhVogQI8EaKTbIkGOLHfYoUOKAI06oUKPBGRe0uOKGDnc88MQLPd4YMAV/ffC/jx8zzLFAgCVCrBAhRoI1UmyQIccWO+xRoMQBR5xQoUaDMy5occUNHe544IkXerwxYAr++uB/Gz9mmGOBAEuEWCFCjARrpNggQ44tdtijQIkDjjihQo0GZ1zQ4oobOtzxwBMv9HhjwBT89cG/GD9mmGOBAEuEWCFCjARrpNggQ44tdtijQIkDjjihQo0GZ1zQ4oobOtzxwBMv9HhjwBT89cE/Hz9mmGOBAEuEWCFCjARrpNggQ44tdtijQIkDjjihQo0GZ1zQ4oobOtzxwBMv9HhjwBT89cH/On7MMMcCAZYIsUKEGAnWSLFBhhxb7LBHgRIHHHFChRoNzrigxRU3dLjjgSde6PHGgCn464P/ZfyYYY4FAiwRYoUIMRKskWKDDDm22GGPAiUOOOKECjUanHFBiytu6HDHA0+80OONAVPw1wf/bPyYYY4FAiwRYoUIMRKskWKDDDm22GGPAiUOOOKECjUanHFBiytu6HDHA0+80OONAVPw1wf/dPyYYY4FAiwRYoUIMRKskWKDDDm22GGPAiUOOOKECjUanHFBiytu6HDHA0+80OONAVPw1wf/ZPyYYY4FAiwRYoUIMRKskWKDDDm22GGPAiUOOOKECjUanHFBiytu6HDHA0+80OONAVPw1wf/8/gxwxwLBFgixAoRYiRYI8UGGXJsscMeBUoccMQJFWo0OOOCFlfc0OGOB554occbA6bgrw/+p/FjhjkWCLBEiBUixEiwRooNMuTYYoc9CpQ44IgTKtRocMYFLa64ocMdDzzxQo83BkzBXx/8j+PHDHMsEGCJECtEiJFgjRQbZMixxQ57FChxwBEnVKjR4IwLWlxxQ4c7HnjihR5vDJiCvz74H8aPGeZYIMASIVaIECPBGik2yJBjix32KFDigCNOqFCjwRkXtLjihg53PPDECz3eGDAFf33w348fM8yxQIAlQqwQIUaCNVJskCHHFjvsUaDEAUecUKFGgzMuaHHFDR3ueOCJF3q8MWAK/vrgvxs/ZphjgQBLhFghQowEa6TYIEOOLXbYo0CJA444oUKNBmdc0OKKGzrc8cATL/R4Y8AU/PXBfzt+zDDHAgGWCLFChBgJ1kixQYYcW+ywR4ESBxxxQoUaDc64oMUVN3S444EnXujxxoAp+OuD/2b8mGGOBQIsEWKFCDESrJFigww5tthhjwIlDjjihAo1GpxxQYsrbuhwxwNPvNDjjQFT8NcH//X4McMcCwRYIsQKEWIkWCPFBhlybLHDHgVKHHDECRVqNDjjghZX3NDhjgeeeKHHGwOm4K8P/vH4McMcCwRYIsQKEWIkWCPFBhlybLHDHgVKHHDECRVqNDjjghZX3NDhjgeeeKHHGwOm4K8P/tH4McMcCwRYIsQKEWIkWCPFBhlybLHDHgVKHHDECRVqNDjjghZX3NDhjgeeeKHHGwOm4K8P/qvxY4Y5FgiwRIgVIsRIsEaKDTLk2GKHPQqUOOCIEyrUaHDGBS2uuKHDHQ888UKPNwZMwV8f/JfjxwxzLBBgiRArRIiRYI0UG2TIscUOexQoccARJ1So0eCMC1pccUOHOx544oUebwyYgr8++C/GjxnmWCDAEiFWiBAjwRopNsiQY4sd9ihQ4oAjTqhQo8EZF7S44oYOdzzwxAs93hgwBX998J+PHzPMsUCAJUKsECFGgjVSbJAhxxY77FGgxAFHnFChRoMzLmhxxQ0d7njgiRd6vDFgCv764D8bP2aYY4EAS4RYIUKMBGuk2CBDji122KNAiQOOOKFCjQZnXNDiihs63PHAEy/0eGPAFPz1wX86fswwxwIBlgixQoQYCdZIsUGGHFvssEeBEgcccUKFGg3OuKDFFTd0uOOBJ17o8caAKfjrg/9k/JhhjgUCLBFihQgxEqyRYoMMObbYYY8CJQ444oQKNRqccUGLK27ocMcDT7zQ440BU/DXB//x+DHDHAsEWCLEChFiJFgjxQYZcmyxwx4FShxwxAkVajQ444IWV9zQ4Y4HnnihxxsDpuCvD/6j8WOGORYIsESIFSLESLBGig0y5Nhihz0KlDjgiBMq1GhwxgUtrrihwx0PPPFCjzcGTMFfH/zD8WOGORYIsESIFSLESLBGig0y5Nhihz0KlDjgiBMq1GhwxgUtrrihwx0PPPFCjzcGTMFfH/yH48cMcywQYIkQK0SIkWCNFBtkyLHFDnsUKHHAESdUqNHgjAtaXHFDhzseeOKFHm8MmIK/PPj/AW/Jq0KQdcCoAAAAAElFTkSuQmCC";

function makeWav() {
  const sampleRate = 8000;
  const numSamples = 800; // 100ms
  const dataBytes = numSamples * 2;
  const buf = Buffer.alloc(44 + dataBytes);
  buf.write("RIFF", 0);
  buf.writeUInt32LE(36 + dataBytes, 4);
  buf.write("WAVE", 8);
  buf.write("fmt ", 12);
  buf.writeUInt32LE(16, 16);
  buf.writeUInt16LE(1, 20);
  buf.writeUInt16LE(1, 22);
  buf.writeUInt32LE(sampleRate, 24);
  buf.writeUInt32LE(sampleRate * 2, 28);
  buf.writeUInt16LE(2, 32);
  buf.writeUInt16LE(16, 34);
  buf.write("data", 36);
  buf.writeUInt32LE(dataBytes, 40);
  return buf;
}

function makeGlb() {
  const mesh = new Mesh(new IcosahedronGeometry());
  const positions = mesh.geometry.attributes.position;
  const bin = Buffer.from(positions.array.buffer);
  const doc = {
    asset: { version: "2.0" },
    scenes: [{ nodes: [0] }],
    nodes: [{ mesh: 0 }],
    meshes: [{ primitives: [{ attributes: { POSITION: 0 } }] }],
    accessors: [{ bufferView: 0, componentType: 5126, count: positions.count, type: "VEC3", min: [-1, -1, -1], max: [1, 1, 1] }],
    bufferViews: [{ buffer: 0, byteLength: bin.length }],
    buffers: [{ byteLength: bin.length }],
  };
  const json = JSON.stringify(doc);
  const chunk = Buffer.from(json.padEnd(Math.ceil(json.length / 4) * 4));
  const words = (...values) => Buffer.from(new Uint32Array(values).buffer);
  return Buffer.concat([
    words(0x46546c67, 2, 28 + chunk.length + bin.length, chunk.length, 0x4e4f534a),
    chunk,
    words(bin.length, 0x004e4942),
    bin,
  ]);
}

function writeFixtures(dir) {
  const mp4 = join(dir, "clip-demo.mp4");
  const png = join(dir, "preview-shot.png");
  const wav = join(dir, "voice-note.wav");
  const glb = join(dir, "mesh-part.glb");
  const html = join(dir, "summary-card.html");
  const mp4Bytes = Buffer.from(MP4_B64, "base64");
  const pngBytes = Buffer.from(PNG_B64, "base64");
  writeFileSync(mp4, mp4Bytes);
  writeFileSync(png, pngBytes);
  writeFileSync(wav, makeWav());
  writeFileSync(glb, makeGlb());
  writeFileSync(html, "<!doctype html><html><body><h1>Drag Demo</h1><p>Local report card</p></body></html>");
  return { mp4, png, wav, glb, html, mp4Bytes, pngBytes };
}

/** Simulates a mouse drag from the center of `selector` by `(dx, dy)` pixels. */
async function pointerDrag(page, selector, dx = 24, dy = 4) {
  await page.ev(`document.querySelector(${JSON.stringify(selector)})?.scrollIntoView({ block: 'center' })`);
  await page.settled();
  const pt = await page.ev(`(() => {
    const el = document.querySelector(${JSON.stringify(selector)});
    if (!el) return null;
    const r = el.getBoundingClientRect();
    return { x: r.left + Math.min(r.width / 2, 40), y: r.top + r.height / 2 };
  })()`);
  if (!pt) throw new Error(`missing selector for drag: ${selector}`);
  await page.send("Input.dispatchMouseEvent", { type: "mousePressed", button: "left", buttons: 1, clickCount: 1, x: pt.x, y: pt.y });
  await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", button: "left", buttons: 1, x: pt.x + dx, y: pt.y + dy });
  await page.send("Input.dispatchMouseEvent", { type: "mouseReleased", button: "left", buttons: 0, clickCount: 1, x: pt.x + dx, y: pt.y + dy });
  await page.settled();
}

export default async function ({ sandbox, chrome, check }) {
  const { dir, project, threads: [thread] } = sandbox.projects[0];
  const fx = writeFixtures(dir);
  const missing = join(dir, "missing-shot.png");

  const markdown = [
    "Here are all generated media assets:",
    "",
    `![Demo clip](${fx.mp4})`,
    "",
    `![Preview shot](${fx.png})`,
    "",
    `![Voice note](${fx.wav})`,
    "",
    `![Mesh part](${fx.glb})`,
    "",
    `![Summary card](${fx.html})`,
    "",
    "![Remote video](https://example.invalid/remote-clip.mp4)",
    "",
    `![Missing shot](${missing})`,
  ].join("\n");

  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { timeout: 15_000 });
  db.prepare("UPDATE timeline_items SET content=? WHERE thread_id=? AND role='assistant'").run(markdown, thread.id);
  db.close();

  const at = `/?project=${project.id}&thread=${thread.id}`;

  // 1. Browser mode: verify DownloadURL payload, zero text/plain or text/uri-list leakage, and live HTTP download + 401 unkeyed.
  const page = await chrome.page(sandbox.base, "desktop", { theme: "light" });
  await page.goto(at);
  check(
    "all media cards render in web mode",
    await page.until(
      `document.querySelector('[data-inline-video] [data-drag-file]') && document.querySelector('[data-inline-image] [data-drag-file]') && document.querySelector('[data-inline-audio] [data-drag-file]') && document.querySelector('[data-inline-model] [data-drag-file]') && document.querySelector('[data-inline-visual-html] [data-drag-file]')`,
      15000,
    ),
  );
  await page.until("document.querySelector('[data-inline-image] img')?.complete && document.querySelector('[data-inline-image] img')?.naturalWidth > 0", 10000);
  await page.ev("document.querySelector('[data-inline-video]')?.scrollIntoView({ block: 'center' })");
  await page.until("document.querySelector('[data-inline-video] video')?.readyState >= 2", 15000);

  check("remote https media stays a safe link without data-drag-file", await page.ev(`Boolean(document.querySelector('a[data-remote-media="true"]')) && !document.querySelector('a[data-remote-media="true"][data-drag-file]') && !document.querySelector('[data-drag-file*="example.invalid"]')`));
  check("missing local file shows fallback without data-drag-file", await page.ev(`document.body.innerText.includes("couldn't be shown") && !document.querySelector('[data-drag-file*="missing-shot.png"]')`));

  const browserDrag = await page.ev(`(() => {
    const selectors = [
      ['video', '[data-inline-video] [data-media-bar] [data-drag-file]'],
      ['image', '[data-inline-image] button[data-drag-file]'],
      ['audio', '[data-inline-audio] [data-media-bar] [data-drag-file]'],
      ['model', '[data-inline-model] [data-drag-file]'],
      ['html', '[data-inline-visual-html] [data-media-bar] [data-drag-file]'],
    ];
    return selectors.map(([kind, sel]) => {
      const el = document.querySelector(sel);
      if (!el) return { kind, missing: true };
      const calls = [];
      let effectAllowed = '';
      const dt = {
        get effectAllowed() { return effectAllowed; },
        set effectAllowed(v) { effectAllowed = v; },
        setData(type, val) { calls.push([type, val]); },
      };
      const ev = new Event('dragstart', { bubbles: true, cancelable: true });
      Object.defineProperty(ev, 'dataTransfer', { value: dt });
      el.dispatchEvent(ev);
      el.dispatchEvent(new Event('dragend', { bubbles: true }));
      return { kind, draggable: el.draggable, effectAllowed, calls };
    });
  })()`);

  for (const item of browserDrag) {
    check(
      `web ${item.kind} sets only DownloadURL`,
      !item.missing &&
        item.draggable === true &&
        item.effectAllowed === "copy" &&
        item.calls.length === 1 &&
        item.calls[0][0] === "DownloadURL" &&
        !item.calls.some(([t]) => t === "text/plain" || t === "text/uri-list"),
      JSON.stringify(item),
    );
  }

  // Fetch the exact DownloadURL from the video handle to verify 200 + Content-Disposition + exact bytes, and 401 when unkeyed.
  const videoDownloadVal = browserDrag.find((x) => x.kind === "video")?.calls?.[0]?.[1] ?? "";
  const videoUrl = videoDownloadVal.slice(videoDownloadVal.indexOf(":", videoDownloadVal.indexOf(":") + 1) + 1);
  check("video DownloadURL has video/mp4 MIME and filename", videoDownloadVal.startsWith("video/mp4:clip-demo.mp4:http://"), videoDownloadVal);

  const liveResp = await fetch(videoUrl);
  const liveBuf = Buffer.from(await liveResp.arrayBuffer());
  check(
    "fetching DownloadURL returns 200, attachment header, and exact bytes",
    liveResp.status === 200 &&
      liveResp.headers.get("content-disposition") === 'attachment; filename="clip-demo.mp4"' &&
      liveBuf.equals(fx.mp4Bytes),
    { status: liveResp.status, cd: liveResp.headers.get("content-disposition"), len: liveBuf.length },
  );

  const unkeyed = new URL(videoUrl);
  unkeyed.searchParams.delete("k");
  const unkeyedResp = await fetch(unkeyed.href);
  check("fetching DownloadURL without key returns 401", unkeyedResp.status === 401, unkeyedResp.status);

  // Verify Save/Copy and Reveal actions exist on MediaBar.
  check(
    "MediaBar exposes copy/save and reveal controls",
    await page.ev(`Boolean(document.querySelector('[data-inline-video] [data-media-bar] [data-media-copy], [data-inline-video] [data-media-bar] [data-media-save]')) && Boolean(document.querySelector('[data-inline-video] [data-media-bar] [data-media-reveal]'))`),
  );

  if (process.env.E2E_SHOTS) {
    await page.ev("document.querySelector('[data-inline-video]')?.scrollIntoView({ block: 'start' })");
    await page.settled();
    await page.shot(join(process.env.E2E_SHOTS, "media-drag-desktop-light.jpg"));
  }

  // Desktop dark screenshot.
  const darkPage = await chrome.page(sandbox.base, "desktop", { theme: "dark" });
  await darkPage.goto(at);
  await darkPage.until("document.querySelector('[data-inline-video] video')?.readyState >= 2", 15000);
  if (process.env.E2E_SHOTS) {
    await darkPage.ev("document.querySelector('[data-inline-video]')?.scrollIntoView({ block: 'start' })");
    await darkPage.settled();
    await darkPage.shot(join(process.env.E2E_SHOTS, "media-drag-desktop-dark.jpg"));
  }

  // 2. Desktop Tauri IPC mock: verify pointer drag >=5px triggers start_file_drag with exact path & preview PNG,
  //    while normal click opens FileView instead of dragging.
  const tauriPage = await chrome.page(sandbox.base, "desktop", { theme: "dark" });
  await tauriPage.send("Page.addScriptToEvaluateOnNewDocument", {
    source: `
      window.__nbDragCalls = [];
      window.__TAURI_INTERNALS__ = {
        invoke(cmd, args) {
          window.__nbDragCalls.push({ cmd, args });
          return Promise.resolve();
        }
      };
    `,
  });
  await tauriPage.goto(at);
  await tauriPage.until("document.querySelector('[data-inline-image] img')?.complete && document.querySelector('[data-inline-image] img')?.naturalWidth > 0", 15000);
  await tauriPage.ev("document.querySelector('[data-inline-video]')?.scrollIntoView({ block: 'center' })");
  await tauriPage.until("document.querySelector('[data-inline-video] video')?.readyState >= 2", 15000);
  await tauriPage.until("document.querySelector('[data-inline-model] canvas')?.tabIndex === 0", 15000);

  const surfaces = [
    ["video bar", "[data-inline-video] [data-media-bar] [data-drag-file]", fx.mp4, true],
    ["image itself", "[data-inline-image] button[data-drag-file]", fx.png, true],
    ["audio bar", "[data-inline-audio] [data-media-bar] [data-drag-file]", fx.wav, false],
    ["3D model bar", "[data-inline-model] [data-drag-file]", fx.glb, false],
    ["html bar", "[data-inline-visual-html] [data-media-bar] [data-drag-file]", fx.html, false],
  ];

  for (const [label, selector, expectedPath, expectPreview] of surfaces) {
    await tauriPage.ev("window.__nbDragCalls.length = 0");
    await pointerDrag(tauriPage, selector, 24, 4);
    const call = await tauriPage.ev("window.__nbDragCalls[0] ?? null");
    check(
      `desktop drag on ${label} calls start_file_drag`,
      call?.cmd === "start_file_drag" &&
        call?.args?.path === expectedPath &&
        (!expectPreview || (typeof call?.args?.previewPngBase64 === "string" && call.args.previewPngBase64.length > 20)),
      JSON.stringify({ label, cmd: call?.cmd, path: call?.args?.path, hasPreview: Boolean(call?.args?.previewPngBase64) }),
    );
    await tauriPage.ev("window.dispatchEvent(new CustomEvent('nb-native-drag-out-end'))");
    await tauriPage.settled();
    check(`desktop drag-out-end clears dragging state on ${label}`, !(await tauriPage.ev(`Boolean(document.querySelector(${JSON.stringify(selector)} + '[data-dragging="true"]'))`)));
  }

  // Normal click on image opens FileView instead of invoking start_file_drag.
  await tauriPage.ev("window.__nbDragCalls.length = 0");
  await tauriPage.ev("document.querySelector('[data-inline-image] button[data-drag-file]')?.scrollIntoView({ block: 'center' })");
  await tauriPage.settled();
  await tauriPage.click("[data-inline-image] button[data-drag-file]");
  check(
    "normal click on image opens FileView without starting drag",
    (await tauriPage.until("document.querySelector('[data-file-view] [data-drag-file]') && !document.querySelector('[data-file-view][data-nb-loading]')", 10000)) &&
      (await tauriPage.ev("window.__nbDragCalls.length === 0")),
  );

  // Dragging FileView header triggers start_file_drag for the open file.
  await pointerDrag(tauriPage, "[data-file-view] [data-drag-file]", 24, 4);
  const headerCall = await tauriPage.ev("window.__nbDragCalls[0] ?? null");
  check(
    "desktop drag on FileView header calls start_file_drag",
    headerCall?.cmd === "start_file_drag" && headerCall?.args?.path === fx.png,
    JSON.stringify(headerCall),
  );
  await tauriPage.ev("window.dispatchEvent(new CustomEvent('nb-native-drag-out-end'))");

  // 3. Phone viewport (390px): verify >=44px touch targets and zero horizontal overflow.
  const phone = await chrome.page(sandbox.base, "phone", { theme: "light" });
  await phone.goto(at);
  await phone.until("document.querySelector('[data-inline-video] [data-media-bar]')", 15000);
  await phone.ev("document.querySelector('[data-inline-video]')?.scrollIntoView({ block: 'start' })");
  await phone.settled();
  const phoneCheck = await phone.ev(`(() => {
    const btns = [...document.querySelectorAll('[data-media-bar] button, [data-media-bar] a')];
    const small = btns.filter((b) => {
      const r = b.getBoundingClientRect();
      return r.width > 0 && (r.width < 44 || r.height < 44);
    }).length;
    const overflow = document.documentElement.scrollWidth > window.innerWidth;
    return { count: btns.length, small, overflow };
  })()`);
  check("phone MediaBar buttons meet 44px touch targets with no horizontal overflow", phoneCheck.count > 0 && phoneCheck.small === 0 && !phoneCheck.overflow, JSON.stringify(phoneCheck));
  if (process.env.E2E_SHOTS) {
    await phone.shot(join(process.env.E2E_SHOTS, "media-drag-phone.jpg"));
  }

  const errors = [...page.errors, ...darkPage.errors, ...tauriPage.errors, ...phone.errors];
  check("no uncaught page errors", errors.length === 0, errors.slice(0, 3));
}
