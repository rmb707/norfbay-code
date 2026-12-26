// The connectors to choose from: find one, add it, leave it out of a project. And skill repositories to look into.
export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { base, api, projects: [{ project, threads }] } = sandbox;
  const page = await chrome.page(base, "desktop");
  const url = `/?project=${project.id}&thread=${threads[0].id}`;
  const listed = (id) => `document.querySelector('[data-catalog-server="${id}"]')`;
  const connectors = async () => {
    await page.goto(url);
    await page.key(",", "m");
    await page.until("document.querySelector('[data-settings-modal]')", 15_000);
    await page.settled();
    await page.click('[data-settings-tab="integrations"]');
  };
  await connectors();
  check("popular connectors are listed without duplicating built-ins", await page.until(`${["figma", "postgres", "cloudflare", "sentry", "stripe"].map(listed).join(" && ")} && !${listed("github")} && !${listed("linear")}`, 15_000));

  const says = (id) => page.ev(`${listed(id)}.innerText`);
  const { servers } = await api("GET", "/api/mcps/catalog");
  const catalogVisible = servers.filter((server) => !["github", "gitlab", "linear"].includes(server.id));
  const unsaid = [];
  for (const server of catalogVisible) if (!(await says(server.id)).includes(server.url ?? [server.command, ...server.args].join(" "))) unsaid.push(server.id);
  check("each says what it starts, or where it connects, before you add it", catalogVisible.length > 5 && unsaid.length === 0, unsaid);
  check("with the exact version", /npx -y @playwright\/mcp@\d+\.\d+/.test(await says("playwright")), await says("playwright"));

  await page.click('[aria-label="Filter integrations"]');
  await page.type("sentry");
  check("the filter searches them too", await page.until(`${listed("sentry")} && !${listed("figma")}`));
  await page.ev(`(() => { const input = document.querySelector('[aria-label="Filter integrations"]'); Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(input, ""); input.dispatchEvent(new Event("input", { bubbles: true })); })()`);
  const category = (name) => page.ev(`[...document.querySelectorAll('[aria-label="Category"] button')].find((button) => button.textContent === "${name}").click()`);
  await category("Design");
  check("and so do the categories", await page.until(`${listed("figma")} && !${listed("cloudflare")}`));
  await category("All");

  await page.until(listed("postgres"));
  await page.click('[data-catalog-add="postgres"]');
  await page.until(`document.querySelector('input[name="DSN"]')`);
  await page.ev(`document.querySelector('input[name="DSN"]').form.querySelector("button").click()`);
  const mine = async () => (await api("GET", "/api/mcps")).connectors.map((card) => card.name);
  check("one that needs a value isn't added without it", !(await mine()).includes("postgres"), await mine());
  await page.click('[data-catalog-add="postgres"]');

  // Context7 works without a key; add it from the catalog and test per-project toggle and duplicate refusal.
  await page.click('[data-catalog-add="context7"]');
  check("adding one puts it with your own", await page.until(`document.querySelector('[data-connector="context7"]') && !${listed("context7")}`, 20_000));

  const inProject = '[data-connector-in-project="context7"] [role="switch"]';
  await page.until(`document.querySelector('${inProject}:not([disabled])')`, 15_000);
  check("a project uses it unless you say no", await page.ev(`document.querySelector('${inProject}').getAttribute("aria-checked")`) === "true");
  await page.ev(`document.querySelector('${inProject}').scrollIntoView({ block: "center" })`);
  await page.click(inProject);
  await page.until(`document.querySelector('${inProject}[aria-checked="false"]:not([disabled])')`);
  const path = `/api/projects/${project.id}/connectors`;
  check("which is saved for this project", (await api("GET", path)).left_out.join() === "context7");
  const agent = await fetch(base + path, { method: "PATCH", headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": threads[0].id }, body: JSON.stringify({ name: "context7", on: true }) });
  check("an agent can't switch it on again", agent.status === 403 && (await api("GET", path)).left_out.join() === "context7", agent.status);
  const twice = await fetch(`${base}/api/mcps/catalog/context7/install`, { method: "POST", headers: { "content-type": "application/json", "x-nb-key": sandbox.key }, body: "{}" });
  check("adding it again is refused", twice.status === 409, twice.status);

  await connectors();
  await page.until(`document.querySelector('[data-connector="context7"]')`, 15_000);
  await page.ev(`document.querySelector('[data-connector="context7"] button').click()`);
  check("and survives a reload", await page.until(`document.querySelector('${inProject}[aria-checked="false"]')`, 15_000));

  // Context7 works without a key. Somebody who saved one still sees it and can take it away.
  await api("POST", "/api/mcps", { name: "context7", transport: "http", url: "https://mcp.context7.com/mcp", bearer_token: "a-key-for-this-check", enabled: false });
  await connectors();
  const context7 = (what) => `[...(document.querySelector('[data-connector="context7"]')?.querySelectorAll("button, span, input") ?? [])].find((it) => (it.ariaLabel ?? it.textContent) === "${what}")`;
  await page.until(`document.querySelector('[data-connector="context7"]')`, 15_000);
  await page.ev(`document.querySelector('[data-connector="context7"] button').click()`);
  check("a saved key shows where none is needed", await page.until(`${context7("Key saved")} && ${context7("API key or token")}`));
  await page.ev(`${context7("Clear")}?.click()`);
  check("and can be cleared", await page.until(`document.querySelector('[data-connector="context7"]') && !${context7("Key saved")} && !${context7("Clear")}`) && !(await api("GET", "/api/mcps")).connectors.find((card) => card.name === "context7").keychain_connected);

  await page.click('[data-settings-tab="skills"]');
  await page.until(`document.querySelector('section[aria-label="Skills"]')`);
  await page.ev(`[...document.querySelectorAll('section[aria-label="Skills"] button')].find((button) => button.textContent.includes("Add skills")).click()`);
  check("skill repositories are offered", await page.until(`document.querySelector('[data-skill-repo="anthropics/skills"]')`, 15_000));
  check("no page errors", page.errors.length === 0, page.errors.join("; "));
}
