// The reply of a chat goes on while another one is open. Back in it, all of its words are there, each of them once.
import { sleep } from "../browser.mjs";
import { WATCH } from "../far.mjs";

export const options = { projects: 1, threads: 2, messages: 2 };

export default async function ({ sandbox, chrome, check }) {
  const { api, projects: [project] } = sandbox;
  const [writes, other] = project.threads;
  const page = await chrome.page(sandbox.base);
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source: WATCH });
  await page.goto(`/?project=${project.id}&thread=${writes.id}`);
  const words = Array.from({ length: 140 }, (_, n) => `w${n}w`).join(" ");
  await page.click(".nb-composer-input");
  await page.type("Count");
  await page.click("[data-send-button]");
  await page.until("document.body.innerText.includes('Done.')", 15_000);
  await api("POST", `/api/threads/${writes.id}/send`, { content: `[[slow]] [[say ${words}]]` });

  /** The numbers of the reply on screen. The message that asked for them has them too, before a bracket. */
  const shown = () => page.ev(`(document.querySelector("main") ?? document.body).innerText.split("]]").pop().match(/w\\d+w/g)?.map((word) => Number(word.slice(1, -1))) ?? []`);
  const isWhole = (numbers) => numbers.every((number, at) => number === at);
  const open = (thread) => page.click(`[aria-label="Projects and threads"] [data-thread-id="${thread.id}"]`);
  check("the reply is being written", await page.until(`/w8w/.test(document.body.innerText.split("]]").pop())`, 15_000));

  const wrong = [];
  const lengths = [];
  for (const away of [100, 700, 1500, 40, 2500, 300]) {
    await open(other);
    await sleep(away);
    await open(writes);
    // The first moment may still show how it was when this chat was left.
    await sleep(500);
    for (let look = 0; look < 6; look++) {
      const numbers = await shown();
      if (!isWhole(numbers) || !numbers.length) wrong.push([away, look, numbers.slice(-6), numbers.length]);
      lengths.push(numbers.length);
      await sleep(100);
    }
  }
  check("back in the chat no word is missing or there twice", !wrong.length, wrong.slice(0, 4));
  check("and the reply goes on", lengths.at(-1) > lengths[0] && lengths.every((length, at) => !at || length >= lengths[at - 1]), lengths);

  // It ends while the other chat is open.
  await open(other);
  await page.until(`document.querySelector('[data-thread-id="${writes.id}"]')?.dataset.threadStatus === "done"`, 30_000);
  await open(writes);
  await page.until(`/w139w/.test(document.body.innerText.split("]]").pop())`, 5_000);
  const all = await shown();
  check("the whole reply is there after its end", isWhole(all) && all.length === 140, [all.length, all.slice(-4)]);

  // Every word of the chat on screen, and none of the others. A new connection has to know that too.
  const heard = async () => {
    await page.ev("__read.length = 0");
    await sleep(1500);
    return page.ev(`__read.filter((text) => text.includes('"text_delta"') && text.includes("${writes.id}")).length`);
  };
  await api("POST", `/api/threads/${writes.id}/send`, { content: `[[slow]] [[say ${words}]]` });
  await page.until(`/w8w/.test(document.body.innerText.split("]]").pop())`, 15_000);
  const near = await heard();
  await open(other);
  await sleep(300);
  const far = await heard();
  await page.ev("__lines.at(-1).socket.close()");
  await page.until("__lines.length > 1 && __lines.at(-1).opened", 10_000);
  await sleep(300);
  const again = await heard();
  check("a window hears the words of the chat it shows only, after a lost connection too", near > 0 && !far && !again, { near, far, again });
  check("no page errors", !page.errors?.length, page.errors ?? []);
}
