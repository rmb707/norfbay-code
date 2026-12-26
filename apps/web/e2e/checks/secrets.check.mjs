// A key goes from the window that asks for it into the store and into a command, and nowhere else. A password
// is only typed into the site it was entered for. Chats are not kept for training unless that is turned on.
import { spawnSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import http from "node:http";
import { join } from "node:path";

process.env.NB_BROWSER_HEADLESS = "1";
export const options = { projects: 2, threads: 1, messages: 0 };

const KEY = "-----BEGIN PRIVATE KEY-----\nc2VjcmV0LWZvci1hLXRlc3Q\nbm90LWEtcmVhbC1rZXk\n-----END PRIVATE KEY-----\n";
const PASSWORD = "correct horse battery";

/** A site with a login page. It remembers what was sent to it. */
function startSite(port) {
  const sent = [];
  const server = http.createServer((req, res) => {
    let body = "";
    req.on("data", (chunk) => (body += chunk)).on("end", () => {
      if (req.method === "POST") {
        const password = new URLSearchParams(body).get("password");
        sent.push(password);
        return res.writeHead(302, { location: password === PASSWORD ? "/home" : "/login" }).end();
      }
      res.setHeader("content-type", "text/html");
      res.end(req.url === "/login"
        ? '<!doctype html><title>Login</title><form method="post" action="/session"><input name="email" type="email"><input name="password" type="password"><button>Sign in</button></form>'
        : "<!doctype html><title>Home</title><h1>Welcome back</h1>");
    });
  });
  const close = () => { server.close(); server.closeAllConnections(); };
  return new Promise((resolve) => server.listen(port, "127.0.0.1", () => resolve({ sent, close, url: `http://127.0.0.1:${port}/login` })));
}

/** Files below `folder` that contain `text`. */
function filesWith(folder, text) {
  return readdirSync(folder, { withFileTypes: true }).flatMap((entry) => {
    const path = join(folder, entry.name);
    if (entry.isDirectory()) return filesWith(path, text);
    return entry.isFile() && readFileSync(path).includes(text) ? [path] : [];
  });
}

export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const page = await chrome.page(sandbox.base);
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  const sheet = "document.querySelector('[data-keychain-prompt-sheet]')";
  const press = async (text, root = "[role=dialog]") => {
    await page.until(`(()=>{document.querySelectorAll('[data-press]').forEach(e=>delete e.dataset.press);const b=[...document.querySelectorAll('${root} button:enabled')].find(e=>e.innerText.trim()===${JSON.stringify(text)});if(b)b.dataset.press='1';return b})()`);
    await page.click("[data-press]");
  };
  const ask = (body) => sandbox.api("POST", "/api/secrets/prompts", { reason: "For a test.", timeout_secs: 60, ...body });

  // Entering a key
  const answered = ask({ service: "test-key", label: "Deploy key", env_var: "DEPLOY_KEY", thread_id: threads[0].id });
  check("a window asks for the key, ready to paste", await page.until(`${sheet}?.contains(document.activeElement)&&document.activeElement.type==='password'`));
  check("which says that the project's commands get it", await page.until(`${sheet}.innerText.includes("own commands get it from now on") && ${sheet}.innerText.includes("Kept for ${project.title}")`));
  await page.key("Escape");
  check("Escape puts it off without declining", await page.until(`!${sheet}&&document.querySelector('[data-topbar-secret-pill]')`));
  await page.click("[data-topbar-secret-pill]");
  await page.until(`${sheet}?.contains(document.activeElement)`);
  await page.ev(`(()=>{const data=new DataTransfer();data.setData('text/plain',${JSON.stringify(KEY)});document.activeElement.dispatchEvent(new ClipboardEvent('paste',{clipboardData:data,bubbles:true,cancelable:true}))})()`);
  check("a pasted private key keeps its lines and stays hidden", await page.until(`(()=>{const t=${sheet}.querySelector('textarea');return t?.value===${JSON.stringify(KEY)}&&getComputedStyle(t).webkitTextSecurity==='disc'})()`));
  await page.ev("window.__fetch=window.fetch;window.fetch=(url,init)=>String(url).includes('/submit')?Promise.reject(new Error('The disk is full')):window.__fetch(url,init)");
  await press("Save");
  check("a failed save says why and keeps the key", await page.until(`${sheet}.querySelector('[role=alert]')?.innerText==='The disk is full'&&${sheet}.querySelector('textarea').value.length===${KEY.length}`));
  // On a slow network, a status worked out before saving arrives after it and still says that the key is wanted.
  await page.ev("window.fetch=async(url,init)=>{const answer=await window.__fetch(url,init);if(/\\/api\\/status/.test(url)){window.__late=(window.__late??0)+1;await new Promise(r=>setTimeout(r,2500));window.__late--}return answer}");
  await page.emit(null, { type: "sign_ins_changed" });
  await page.until("window.__late > 0");
  await press("Save");
  const answer = await answered;
  await page.until(`!${sheet}`);
  const again = await page.until(sheet, 4000);
  check("the window does not come back after saving", !again);
  await page.ev("window.fetch=window.__fetch");
  const live = async () => (await sandbox.api("GET", "/api/workspace/tree")).nodes.flatMap((node) => node.threads).find((tn) => tn.thread.id === threads[0].id).live_status;
  check("the thread is not left waiting", (await live()) === "idle", await live());
  check("the agent hears that it is saved, not what it is", answer.status === "stored" && !JSON.stringify(answer).includes("c2VjcmV0"), answer.status);

  // Its project has it from now on, which the window said.
  const { keys } = await sandbox.api("GET", `/api/projects/${project.id}/keys`);
  check("the project gets the key by its name", keys.length === 1 && keys[0].env_var === "DEPLOY_KEY" && keys[0].saved, keys);
  const service = `nb-code-project-${project.id}`;
  const foreign = await sandbox.api("POST", "/api/secrets/run", { command: "true", secrets: [{ service, account: "DEPLOY_KEY", env_var: "DEPLOY_KEY" }] }).catch((e) => String(e));
  check("and nobody else does", String(foreign).includes("belongs to another project"), foreign);

  // Using it
  const run = (command) => sandbox.api("POST", "/api/secrets/run", { command, thread_id: threads[0].id });
  const [size, shown] = await Promise.all([run('printf %s "$DEPLOY_KEY" | wc -c'), run('printf %s "$DEPLOY_KEY"; printf %s "$DEPLOY_KEY" | base64 | tr -d "\\n"')]);
  check("a command gets the exact key", Number(size.stdout) === KEY.length, size.stdout.trim());
  check("its output does not show the key", !/c2VjcmV0|bm90LWEt|YzJWamNtVjB/.test(shown.stdout), shown.stdout.slice(0, 80));
  const kept = filesWith(sandbox.root, "c2VjcmV0LWZvci1hLXRlc3Q");
  const store = join(sandbox.home, "secrets.json");
  check("only the store has it, and only its owner can read that", kept.join() === store && (statSync(store).mode & 0o777) === 0o600, kept);
  // Two requests, and a list of threads that loads slowly after the first answer.
  await page.ev("window.fetch=async(url,init)=>{if(String(url).includes('/workspace/tree'))await new Promise((r)=>setTimeout(r,300));return window.__fetch(url,init)}");
  const declined = ask({ service: "other-key", label: "Other key" });
  await page.until(`${sheet}?.innerText.includes('Other key')`);
  const next = ask({ service: "next-key", label: "Next key" });
  await page.until("document.querySelector('[data-topbar-secret-pill]')?.innerText.includes('2')");
  await press("Decline");
  check("declining tells the agent", (await declined).status === "cancelled", (await declined).status);
  await page.until(`${sheet}?.innerText.includes('Next key')`);
  check("the next request opens and stays open", !(await page.until(`!${sheet}`, 4000)));
  await page.ev("window.fetch=window.__fetch");
  await page.ev(`void(${sheet}||document.querySelector('[data-topbar-secret-pill]').click())`);
  await press("Decline");
  await next;

  // The list on the left doesn't have a hidden project, and only one of these two goes to it.
  const away = sandbox.projects[1];
  await sandbox.api("POST", `/api/projects/${away.project.id}/archive`, { archived: true });
  await page.until(`!document.body.innerText.includes(${JSON.stringify(away.project.title)})`);
  const mixed = ask({
    service: "shop-api", label: "Shop", thread_id: away.threads[0].id,
    fields: [{ key: "id", service: "shop-api", label: "Shop number", env_var: "SHOP_ID" }, { key: "secret", service: "shop-login", label: "Shop password" }],
  });
  const says = (words) => page.until(`${sheet}?.innerText.includes(${JSON.stringify(words)})`);
  check("a hidden project is named too", await says(`needs this in ${away.project.title}`));
  check("and what goes to it", (await says(`Shop number: Kept for ${away.project.title}`)) && (await says("The rest is kept there as shop-login")), await page.ev(`${sheet}?.innerText`));
  await press("Decline");
  await mixed;

  // Signing in
  const [site, otherSite] = await Promise.all([startSite(sandbox.port + 10), startSite(sandbox.port + 11)]);
  let session;
  try {
    session = (await sandbox.api("POST", "/api/browser/sessions", { url: site.url })).observation.session_id;
    const field = "document.querySelector('[data-sign-in-sheet] input[type=password]')";
    const fill = async (password) => {
      await page.until(`${field}?.value === ''`);
      await page.ev(`${field}.focus()`);
      await page.type(password);
    };
    check("a page that needs a login shows a button", await page.until("document.querySelector('[data-topbar-sign-in-pill]')", 10_000));
    await page.click("[data-topbar-sign-in-pill]");
    await page.until("document.querySelector('[data-sign-in-sheet] input[type=password]')");
    await fill("wrong");
    await press("Sign in");
    check("a wrong password is reported", await page.until("document.querySelector('[data-sign-in-sheet] [role=alert]')?.innerText.includes('the password can be wrong')", 25_000));
    // The agent moves on while its owner is about to press the button.
    await fill(PASSWORD);
    await sandbox.api("POST", `/api/browser/sessions/${session}/act`, { action: "navigate", url: otherSite.url });
    const late = await sandbox.api("POST", `/api/browser/sessions/${session}/sign-in`, { url: site.url, password: PASSWORD }).catch(String);
    check("a password is not typed into another site", String(late).includes("moved on") && otherSite.sent.length === 0, late);
    check("and has to be typed again for it", await page.until(`${field}?.value === ''`, 10_000));
    // The window for the first site takes the place of this one, and what is typed before that is gone.
    await page.ev(`void(${field}.dataset.before = '1')`);
    await sandbox.api("POST", `/api/browser/sessions/${session}/act`, { action: "navigate", url: site.url });
    await page.until(`${field} && !${field}.dataset.before`);
    await fill(PASSWORD);
    await press("Sign in");
    check("the right one signs in and closes the window", await page.until("!document.querySelector('[data-sign-in-sheet]')", 15_000) && site.sent.at(-1) === PASSWORD);
  } finally {
    if (session) await sandbox.api("DELETE", `/api/browser/sessions/${session}`);
    spawnSync("pkill", ["-f", `user-data-dir=${sandbox.root}/`]);
    site.close();
    otherSite.close();
  }

  // Training
  const training = await sandbox.api("GET", "/api/training/status");
  check("chats are not kept or uploaded for training", !training.capture_enabled && !training.upload_enabled);
  await page.click(".nb-composer-input");
  await page.type("Change the header");
  await page.key("Enter");
  await page.until("document.querySelector('[data-timeline-scroll]').innerText.includes('Here is the plan')", 10_000);
  await page.until("!document.querySelector('[data-stop-turn-btn]')", 15_000);
  const folder = join(sandbox.home, "training");
  check("a finished turn leaves no training file", !existsSync(folder) || filesWith(folder, "header").length === 0);
  check("an upload that is off says so", await sandbox.api("POST", "/api/training/sync").then(() => false, (error) => error.message.includes("409")));
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
