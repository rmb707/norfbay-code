// A program of the project with a real window, on a screen of its own: allowed, watched, used, given back and ended.
// Without the programs this needs (see `machine.rs`), it checks that nothing starts and that the panel says why.
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { button, connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 1, threads: 2, messages: 2 };

const PANEL = "document.querySelector('[data-virtual-desktop]')";
const CANVAS = `${PANEL}?.querySelector('canvas')`;
/** How many places on the program's screen aren't black. */
const DRAWN = `(() => { const c = ${CANVAS}; if (!c) return 0; const { data } = c.getContext("2d").getImageData(0, 0, c.width, c.height); let lit = 0; for (let i = 0; i < data.length; i += 4000) if (data[i] > 40) lit++; return lit; })()`;

export default async function ({ sandbox, chrome, check }) {
  const [{ project, threads, dir }] = sandbox.projects;
  const [thread, other] = threads;
  writeFileSync(join(dir, "nb.json"), JSON.stringify({ actions: { order: "zenity --entry --title Order --text 'Your name'", nap: "sleep 5201", list: "if [ -n \"$DISPLAY\" ]; then seq 1 140 | zenity --text-info --width 600 --height 450; fi" } }));
  const path = `/api/projects/${project.id}/threads/${thread.id}/desktop`;
  const agent = async (method, address, body, asker = thread.id) => {
    const answer = await fetch(sandbox.base + address, { method, headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": asker }, body: body && JSON.stringify(body) });
    return { status: answer.status, frame: Number(answer.headers.get("x-nb-frame")), body: await answer.text() };
  };
  const session = async () => (await sandbox.api("GET", path)).session;
  /** Programs of this sandbox's sessions that still run. */
  const running = () => execFileSync("ps", ["axww", "-o", "args="], { encoding: "utf8", maxBuffer: 64 << 20 }).split("\n").filter((line) => /bwrap/.test(line) && line.includes(sandbox.root)).length;

  const { problem } = await sandbox.api("GET", path);
  const page = await chrome.page(sandbox.base, "desktop");
  await page.goto(`/?project=${project.id}&thread=${thread.id}&panel=browser`);
  await page.until("document.querySelector('[data-thread-view=desktop]')");
  await page.click("[data-thread-view=desktop]");
  check("the panel is there", await page.until(PANEL, 10_000));
  if (problem || !existsSync("/usr/bin/zenity")) {
    check.leftOut(`everything with a window, such as its picture, scrolling, keys and zoom: ${problem ?? "zenity is missing"}`);
    if (!problem) return;
    check("it says why nothing can run", await page.until(`${PANEL}.innerText.includes(${JSON.stringify(problem)})`));
    check("and offers nothing", !(await page.ev(`!!${PANEL}.querySelector('button')`)));
    const digest = (await sandbox.api("GET", path)).actions[0].digest;
    const refused = await sandbox.api("POST", path, { action: "order", digest }).catch(String);
    check("nor can it be started any other way", String(refused).includes("501") && running() === 0, refused);
    return;
  }

  const open = async (name) => {
    const it = `${PANEL}.querySelector('button[aria-label$="pen ${name}"]')`;
    await page.until(`${it} && !${it}.disabled`);
    await page.ev(`${it}.click()`);
  };
  const status = (text) => page.until(`${PANEL}.innerText.includes(${JSON.stringify(text)})`);
  const press = (text) => page.ev(`${button(text, PANEL)}.click()`);

  check("what it would run is shown before it may", (await page.until(`${button("Allow and open", PANEL)}`)) && (await page.ev(`${PANEL}.innerText.includes("zenity --entry")`)));
  const unasked = await agent("POST", path, { action: "order" });
  check("an agent can't start what the person didn't agree to", unasked.status === 409 && !(await session()), unasked);
  await open("Order");
  check("the window shows up", await page.until(`${DRAWN} > 5`, 20_000), await page.ev(DRAWN));
  check("and nobody uses it yet", await status("Nobody is using it"));
  await page.click('[data-virtual-desktop] [aria-label="Actual size"]');
  check("the application can be read at its original size", await page.until(`${CANVAS}.clientWidth === ${CANVAS}.width`));
  await page.click('[data-virtual-desktop] [aria-label="Fit to panel"]');
  check("it fits again", await page.until(`${CANVAS}.clientWidth <= ${PANEL}.clientWidth`));
  const { id } = await session();
  const connectAgent = () => connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: thread.id });
  const client = connectAgent();
  try {
    const target = { host: "thread-desktop" };
    const listed = await client.call("computer_targets", target);
    check("MCP sees this thread's program", listed.data?.session?.id === id, listed.failed ? listed.text : "");
    const seen = await client.call("computer_observe", target);
    check("an agent gets the actual program picture", seen.data?.state_id?.startsWith("window:") && seen.picture?.startsWith("iVBOR"), seen.failed ? seen.text : "");
    const moved = await client.call("computer_act", { state_id: seen.data?.state_id, action: "move", x: 110, y: 127 });
    check("an agent moves the program's pointer over MCP", moved.data?.ok === true, moved.text?.slice(0,120));
    const keys = await client.call("computer_act", { state_id: seen.data.state_id, action: "key", key: "Control+a" });
    const typed = await client.call("computer_act", { state_id: seen.data.state_id, action: "type", text: "Preview" });
    check("MCP sends keys and text", keys.data?.ok && typed.data?.ok);
    const denied = await client.call("nb_action_run", { action: "nap", do: "open_window", project_id: project.id });
    check("MCP cannot open an unapproved program", denied.failed && denied.text.includes("agreed"), denied.text?.slice(0,140));
  } finally {
    client.close();
  }

  const input = async (act, asker) => agent("POST", `${path}/input`, { session: id, frame: (await agent("GET", `${path}/frame?session=${id}`)).frame, act }, asker);
  check("the agent of another thread doesn't get to it", (await input({ do: "text", text: "x" }, other.id)).status === 403);
  check("the agent of this one does", (await input({ do: "text", text: "agent" })).status === 200);
  check("and the person sees that", await status("The agent is using it"));

  await press("Use it yourself");
  check("the person takes the mouse", await status("You have the mouse and keyboard"));
  const refused = await input({ do: "text", text: "x" });
  check("the agent waits meanwhile", refused.status === 409 && refused.body.includes("The person is using it"), refused);
  const late = await chrome.page(sandbox.base, "phone");
  await late.goto(`/?project=${project.id}&thread=${thread.id}&panel=browser`);
  await late.until("document.querySelector('[data-thread-view=desktop]')");
  await late.click("[data-thread-view=desktop]");
  check("another device of theirs shows it too", await late.until(`${PANEL}?.innerText.includes("in another window")`, 10_000));
  const widths = `({ picture: ${CANVAS}?.getBoundingClientRect().right, page: document.documentElement.scrollWidth, phone: innerWidth })`;
  check("and fits on a phone", await late.until(`(w => w.picture <= w.phone && w.page <= w.phone)(${widths})`), await late.ev(widths));
  await late.close();
  await page.send("Page.bringToFront");

  // The field of the dialog, on the 1280 × 800 pixels of the screen.
  const [left, top, width] = await page.ev(`(b => [b.x, b.y, b.width])(${CANVAS}.getBoundingClientRect())`);
  const at = { x: left + (150 / 1280) * width, y: top + (128 / 1280) * width, button: "left", clickCount: 1 };
  for (const type of ["mousePressed", "mouseReleased"]) await page.send("Input.dispatchMouseEvent", { type, ...at });
  await page.key("a", "c");
  for (const letter of "Ada") await page.key(letter);
  await page.type(" Lovelace é");
  await page.until("false", 800); // The picture of the last letter is on its way.
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "virtual-desktop.jpg"));
  await page.key("Enter");
  check("clicks and keys reach the program, and its end is told", await status("The program closed."), await page.ev(`${PANEL}.innerText`));
  check("with what it said", await page.ev(`${PANEL}.innerText.includes("Ada Lovelace é")`), (await session()).ended);

  await open("Order");
  await page.until(`${DRAWN} > 5`, 20_000);
  await press("Use it yourself");
  await status("You have the mouse and keyboard");
  await page.goto("/");
  check("whoever leaves gives the mouse back", await poll(async () => (await session()).used_by === "nobody"));
  await page.goto(`/?project=${project.id}&thread=${thread.id}&panel=browser`);
  await page.until("document.querySelector('[data-thread-view=desktop]')");
  await page.click("[data-thread-view=desktop]");
  check("and finds the program again", await page.until(`${DRAWN} > 5`, 10_000));
  await press("End");
  check("ending it ends everything", (await status("It was ended.")) && (await poll(() => running() === 0)), running());

  // A persistent project agreement is separate from the one-off "Allow and open" in the panel.
  const actions = `/api/projects/${project.id}/actions`;
  const list = (await sandbox.api("GET", actions)).actions.find((a) => a.id === "list");
  const { run } = await sandbox.api("POST", actions + "/run", { action: "list", digest: list.digest });
  await sandbox.api("POST", `/api/action-runs/${run.id}/stop`);
  const tool = connectAgent();
  try {
    const started = await tool.call("nb_action_run", { project_id: project.id, action: "list", do: "open_window" });
    const desktop = started.data?.session?.id;
    check("an approved action opens over MCP", !!desktop, started.failed ? started.text : "");
    const look = () => tool.call("computer_observe", { host: "thread-desktop" });
    const act = (state_id, data) => tool.call("computer_act", { state_id, ...data });
    await page.until(`${DRAWN} > 5`, 20_000);
    const first = await look();
    const atList = { x: 110, y: 128 };
    const moved = await act(first.data.state_id, { action: "move", ...atList });
    check("agent moves over the scrollable document", moved.data?.ok === true);
    const beforeScroll = await look();
    const still = await act(beforeScroll.data.state_id, { action: "scroll", dy: 0, ...atList });
    check("a scroll that moves nothing is refused", still.failed);
    const scrolled = await act(beforeScroll.data.state_id, { action: "scroll", dy: -3, ...atList });
    check("the program visibly scrolls over MCP", scrolled.data?.ok && await poll(async () => {
      const after = await look();
      return !!after.picture && after.picture !== beforeScroll.picture;
    }));
    const old = (await look()).data.state_id;
    await press("Use it yourself");
    await status("You have the mouse and keyboard");
    await press("Give it back");
    await status("Nobody is using it");
    const stale = await act(old, { action: "click", ...atList });
    check("a handoff invalidates the agent's old picture", stale.failed && /look again/i.test(stale.text), stale.text);
    const shut = await tool.call("nb_action_run", { project_id: project.id, action: desktop, do: "close_window" });
    check("an agent closes only its program", !!shut.data?.session?.ended, shut.failed ? shut.text : "");
  } finally { tool.close(); }

  await open("Nap");
  await status("Nobody is using it");
  const before = running();
  const ours = page.errors.length;
  await sandbox.restart("SIGKILL");
  check("nothing goes on running after a crash", before > 0 && (await poll(() => running() === 0)), [before, running()]);
  check("it is over for the page too, and asks again", await page.until(button("Allow and open", PANEL), 15_000));
  await open("Nap");
  await status("Nobody is using it");
  const folders = readdirSync(join(sandbox.home, "virtual-desktops"));
  check("what the crash left on the disk goes with the next start", folders.length === 1, folders);
  await press("End");
  await status("It was ended.");
  check("no page errors", ours === 0, page.errors.slice(0, 3));
}
