// Someone clicks into a password field that a script of an agent listens to, so the page is loaded again. It says so also
// when Chrome takes long for that, as on a busy computer.
import { fileURLToPath } from "node:url";
import { chromePorts, poll } from "../helpers.mjs";
import { options as inWindows } from "./sign-in-by-hand.check.mjs";
import { form, onSites } from "./sign-in-safety.check.mjs";

export const options = { ...inWindows, env: { ...inWindows.env, NB_BROWSER_EMPTIES_AFTER: "12000", NB_BROWSER_ARRIVES_AFTER: "11000", NB_REAL_CHROME_BIN: fileURLToPath(new URL("../dropping-chrome.mjs", import.meta.url)) } };

export default onSites({ "/stay": form('onsubmit="return false"') }, ({ sandbox, agent, site, check, run, ownPage }) => ({
  async "a page that Chrome takes long to empty and to show again"() {
    const url = site.at("slow", "/stay");
    const session = await ownPage(url, { window: true });
    await run(session, "addEventListener('keydown', ({ key }) => (localStorage.heard = (localStorage.heard ?? '') + key), true); document.title = 'Listened to'");

    const windows = async () => {
      const lists = chromePorts(sandbox.home).map((port) => fetch(`http://127.0.0.1:${port}/json/list`).then((listed) => listed.json(), () => []));
      return (await Promise.all(lists)).flat().filter(({ type }) => type === "page");
    };
    const line = new WebSocket((await windows()).find((page) => page.url === url).webSocketDebuggerUrl);
    await new Promise((opened, failed) => ((line.onopen = opened), (line.onerror = failed)));
    const waiting = [];
    line.onmessage = ({ data }) => (({ id, result }) => waiting[id]?.(result))(JSON.parse(data));
    // Chrome can lose a question while it takes the page away. Whoever asked goes on then, and may ask again. The page stands
    // still for up to 11 seconds here, which is no loss.
    const send = (method, params) => new Promise((done) => {
      line.send(JSON.stringify({ id: waiting.push(done) - 1, method, params }));
      setTimeout(done, 20_000);
    });
    const read = async (script) => {
      for (let again = 2; ; again--) {
        const answer = await send("Runtime.evaluate", { expression: script, returnByValue: true });
        if (answer?.result || !again) return answer?.result?.value;
      }
    };
    const click = async () => {
      const [x, y] = await read("(({ x, y, width, height }) => [x + width / 2, y + height / 2])(document.querySelector('[type=password]').getBoundingClientRect())");
      for (const type of ["mousePressed", "mouseReleased"]) await send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
    };

    await click();
    const isBack = await poll(() => read("document.title === 'Sign in' && document.readyState === 'complete' && document.documentElement.innerText.includes('The page was loaded again')"), 60_000);
    check("the page comes back and says so, although Chrome took long for both", isBack, (await windows()).map(({ url, title }) => [url, title]));
    if (isBack) {
      await click();
      for (const key of "test pass 5") for (const type of ["keyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key, ...(type === "keyDown" && { text: key }) });
      const typed = await read("[document.querySelector('[type=password]').value, localStorage.heard ?? '']");
      check("and only the page gets what is typed", typed?.join() === "test pass 5,", typed ?? "Chrome did not answer");
    }
    line.close();
    await agent.call("computer_close", { session_id: session });
  },
}));
