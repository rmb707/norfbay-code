// Model servers on this computer: whether a model fits in memory, and a download through Ollama with its size first, its
// progress and a way to stop. Ollama and its library are stand-ins here: nothing is downloaded or started.
import { createServer } from "node:http";

const env = (port) => ({ NB_OLLAMA_LIBRARY: `http://127.0.0.1:${port + 11}` });
export const options = { projects: 1, threads: 1, messages: 0, onboarded: false, env };

const GB = 1e9;
const listen = (server, port) => new Promise((ready) => server.listen(port, "127.0.0.1", ready));

export default async function ({ sandbox, chrome, check }) {
  const { api, port } = sandbox;
  const shot = async (page, name) => void (process.env.E2E_SHOTS && (await page.shot(`${process.env.E2E_SHOTS}/${name}.jpg`)));

  const models = [{ name: "tiny:1b", size: 0.05 * GB }, { name: "huge:9000b", size: 9000 * GB }, { name: "far:cloud", size: 384, remote_host: "https://ollama.com" }];
  let pulling = null;
  let hungUp = 0;
  const ollama = createServer((request, response) => {
    const say = (body) => response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(body));
    if (request.url === "/v1/models") return say({ object: "list", data: models.map(({ name }) => ({ id: name, object: "model", owned_by: "library" })) });
    if (request.url === "/api/tags") return say({ models });
    if (request.url === "/api/ps") return say({ models: [] });
    if (request.url !== "/api/pull") return response.writeHead(404).end();
    response.writeHead(200, { "content-type": "application/x-ndjson" });
    pulling = (line) => response.write(`${JSON.stringify(line)}\n`);
    response.on("close", () => response.writableFinished || hungUp++);
    pulling({ status: "pulling a", digest: "a", total: 5 * GB, completed: 2 * GB });
  });
  const library = createServer((request, response) => {
    const known = request.url === "/v2/library/new/manifests/8b";
    response.writeHead(known ? 200 : 404).end(known ? JSON.stringify({ config: { size: 500 }, layers: [{ size: 5 * GB }] }) : "{}");
  });
  await listen(ollama, port + 10);
  await listen(library, port + 11);

  await api("POST", "/api/settings/providers", { id: "my-ollama", display_name: "My models", driver: "open_ai_compat", enabled: true, provider_tier: "local", is_open_weight: true, base_url: `http://127.0.0.1:${port + 10}/v1`, default_model: "tiny:1b", allowed_models: [] });
  const refused = (work) => work.then(() => "", (error) => String(error));
  const at = "/api/providers/my-ollama/ollama";
  check("nothing is downloaded before its size was shown", (await refused(api("POST", at, { model: "new:8b" }))).includes("Look up its size first") && !pulling);
  check("a name the library doesn't have is refused", (await refused(api("GET", `${at}/size?model=none`))).includes("has no none:latest"));

  // What the first-run screen says of them. The usual ports of this computer may be taken by something else.
  const found = [
    { name: "Ollama", base_url: "http://127.0.0.1:11434/v1", models: ["huge:9000b", "tiny:1b"], memory: { "huge:9000b": { fit: "too_large", size: 900 * GB, all: 16 * GB }, "tiny:1b": { fit: "fits", size: 5.2 * GB, all: 16 * GB } } },
    { name: "MLX", base_url: "http://127.0.0.1:8080/v1", models: ["mlx-community/some-model-4bit"], memory: {} },
  ];
  for (const size of ["desktop", "phone"]) {
    const page = await chrome.page(sandbox.base, size);
    await page.send("Page.addScriptToEvaluateOnNewDocument", { source: `{
      const real = window.fetch;
      window.fetch = async (url, init) => {
        const answer = await real(url, init);
        if (!String(url).endsWith("/api/setup")) return answer;
        return new Response(JSON.stringify({ ...(await answer.json()), servers: ${JSON.stringify(found)} }), { headers: { "content-type": "application/json" } });
      };
    }` });
    await page.goto("/");
    const row = (name) => `[...document.querySelectorAll('[data-onboarding] label')].find((l) => l.innerText.startsWith('${name}'))`;
    check(`${size}: the first screen starts with a model that fits`, await page.until(`${row("Ollama")}?.innerText.includes('Starts with tiny:1b. 5.2 GB, fits in memory.')`, 15_000), await page.ev(`${row("Ollama")}?.innerText`));
    check(`${size}: and says when it can't tell`, await page.ev(`${row("MLX")}.innerText.includes('Memory it needs: unknown.')`));
    await page.ev(`${row("MLX")}.scrollIntoView({ block: 'center' })`);
    await shot(page, `first-run-local-${size}`);
    await page.close();
  }
  await api("POST", "/api/settings/onboarding", { completed: true });

  for (const size of ["desktop", "phone"]) {
    const page = await chrome.page(sandbox.base, size);
    await page.goto("/");
    await page.key(",", "m");
    await page.until("document.querySelector('[data-settings-tab=local]')");
    await page.ev("document.querySelector('[data-settings-tab=local]').click()");
    const box = "document.querySelector('[data-provider=my-ollama] [data-ollama-download]')";
    const press = (name) => page.ev(`[...${box}.querySelectorAll('button')].find((b) => b.innerText.startsWith('${name}')).click()`);
    const says = (text, ms) => page.until(`${box}?.innerText.includes(${JSON.stringify(text)})`, ms);
    await page.until("document.querySelector('[data-provider-models=my-ollama]')", 15_000);
    await page.click("[data-provider-models=my-ollama]");
    // Where a graphics card could have the room, nobody can say that it is too large.
    const fit = (id) => `document.querySelector('[data-model-toggle="my-ollama::${id}"] [data-model-memory]')?.dataset.modelMemory`;
    check(`${size}: each model says whether it fits`, await page.until(`['too_large', 'unknown'].includes(${fit("huge:9000b")}) && ['fits', 'tight'].includes(${fit("tiny:1b")}) && ${fit("far:cloud")} === 'unknown'`));

    check(`${size}: and its name can be read beside it`, await page.ev("(() => { const name = document.querySelector('[data-model-toggle=\"my-ollama::huge:9000b\"] [title]'); return name.scrollWidth <= name.clientWidth; })()"));

    pulling = null;
    const before = hungUp;
    await page.until(box);
    await page.ev(`${box}.scrollIntoView({ block: 'center' })`);
    await page.click("[data-ollama-download] input");
    await page.type("new:8b");
    await press("Show size");
    check(`${size}: the size comes first`, (await says("Download 5 GB")) && !pulling, await page.ev(`${box}?.innerText`));
    await shot(page, `ollama-size-${size}`);
    await press("Download");
    check(`${size}: then it downloads and tells how far it is`, await says("2 GB of 5 GB"));
    check(`${size}: a second one waits`, (await refused(api("POST", at, { model: "new:8b" }))).includes("still downloading"));
    await shot(page, `ollama-progress-${size}`);
    check(`${size}: nothing sticks out`, await page.ev("document.documentElement.scrollWidth <= innerWidth"));
    await press("Stop");
    check(`${size}: it can be stopped`, await says("Stopped."));
    for (let wait = 0; hungUp === before && wait < 50; wait++) await new Promise((next) => setTimeout(next, 100));
    check(`${size}: and Ollama hears of it`, hungUp === before + 1);

    await page.click("[data-ollama-download] input");
    await page.type("new:8b");
    await press("Show size");
    await says("Download 5 GB");
    await press("Download");
    await says("2 GB of 5 GB");
    pulling(size === "desktop" ? { error: "no space left on device" } : { status: "success" });
    check(`${size}: ${size === "desktop" ? "why it failed is said" : "and it says when it is done"}`, await says(size === "desktop" ? "Ollama says: no space left on device" : "new:8b is downloaded."));
    check(`${size}: no page errors`, page.errors.length === 0, page.errors.join("; "));
    await page.close();
  }
  for (const server of [ollama, library]) {
    server.closeAllConnections();
    server.close();
  }
}
