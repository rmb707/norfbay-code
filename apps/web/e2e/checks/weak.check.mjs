// A phone on a train: what was there is shown at once, and what is written without a connection goes out later, once.
import { farAway, OWNER } from "../far.mjs";
import { poll } from "../helpers.mjs";

export const options = { projects: 2, threads: 3, messages: 12, env: OWNER };

const SCROLL = "document.querySelector('[data-timeline-scroll]')";
const BOX = "document.querySelector('.nb-composer-input')";
const WAITING = "[...document.querySelectorAll('[data-unsent-item]')].map((item) => item.innerText.split('\\n')[0].trim())";
const RUNNING = "document.querySelector('[data-stop-turn-btn]')";

export default async function ({ sandbox, chrome, check }) {
  const far = await farAway(sandbox, sandbox.port + 11);
  try {
    const { project, threads: [one, two] } = sandbox.projects[0];
    const page = await chrome.page(far.base, "phone");
    const address = `/?project=${project.id}&thread=${one.id}`;
    const visit = () => page.send("Page.navigate", { url: far.base + address });
    const write = async (text) => { await page.click(".nb-composer-input"); await page.type(text); await page.click("[data-send-button]"); };
    const arrived = async (text, thread = one) => (await sandbox.api("GET", `/api/threads/${thread.id}/state?tools=brief`)).timeline.filter((item) => item.role === "user" && item.content.includes(text)).length;
    const idle = () => page.until(`!${RUNNING}`, 15_000);

    // Opening again shows the last known state before anything answers.
    await page.goto(address);
    const words = await page.ev(`${SCROLL}.innerText.trim().slice(-120)`);
    const letGo = far.hold(/ \/api\//);
    await visit();
    check("opening again shows the thread before NB Code answers", await page.until(`${SCROLL}?.innerText.includes(${JSON.stringify(words)})`, 4000), await page.ev("document.body.innerText.slice(0, 200)"));
    await page.click("[data-show-sidebar-btn]");
    check("and the threads in the list", await page.until(`document.querySelector("[data-drawer=nav]")?.innerText.includes(${JSON.stringify(two.title)})`, 2000));
    await page.key("Escape");
    check("without saying that something runs", !(await page.ev(`Boolean(${RUNNING})`)));
    await sandbox.api("POST", `/api/threads/${one.id}/send`, { content: "Written at the desk meanwhile" });
    letGo();
    check("then what is new comes in", await page.until(`${SCROLL}.innerText.includes("Written at the desk meanwhile")`, 10_000));
    await page.ready();
    await page.until(`${SCROLL}.innerText.includes("Here is the plan") && !${RUNNING}`, 15_000);

    // Without a connection.
    far.cut();
    await write("First from the tunnel");
    check("a message without a connection waits in the thread", await page.until(`${WAITING}.join() === "First from the tunnel"`), await page.ev(WAITING));
    check("the box is free for the next one", await page.ev(`${BOX}.value === ""`));
    check("and nothing seems to be running", await page.until(`!${RUNNING}`));
    await write("Second from the tunnel");
    await write("Third from the tunnel");
    check("the next ones wait behind it", await page.until(`${WAITING}.length === 3`), await page.ev(WAITING));
    check("it says when they go out", await page.ev("document.querySelector('[data-unsent-messages] [role=status]').innerText.includes('when the connection is back')"));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/weak-waiting.jpg`);

    await page.click("[data-unsent-item]:nth-of-type(3) [data-unsent-edit]");
    check("Edit takes one back into the box", await page.until(`${BOX}.value === "Third from the tunnel" && ${WAITING}.length === 2`), await page.ev(WAITING));

    // Pages open again, but nothing can be sent yet.
    far.mend();
    far.cut(/^POST /);
    await page.goto(address);
    check("they are still there after opening the page again", await page.until(`${WAITING}.join() === "First from the tunnel,Second from the tunnel"`), await page.ev(WAITING));

    far.mend();
    await page.click("[data-unsent-try]");
    check("with a connection they go out", await page.until(`${WAITING}.length === 0 && ${SCROLL}.innerText.includes("Second from the tunnel")`, 15_000), await page.ev(WAITING));
    const order = await page.ev(`["First from", "Second from"].map((text) => ${SCROLL}.innerText.indexOf(text))`);
    check("in the order they were written", order[0] > 0 && order[0] < order[1], order);
    await idle();
    // The second one may wait for the end of the first one's reply.
    await poll(async () => (await arrived("Second from")) > 0);
    const counts = [await arrived("First from"), await arrived("Second from")];
    check("each of them once", counts.join() === "1,1", counts);

    // It arrived, but the answer to it was lost on the way back.
    await page.ev(`${BOX}.select()`);
    await page.key("Backspace");
    far.loseAnswer(/^POST .*\/send/);
    await write("Only once please");
    check("a message whose answer got lost is not sent twice", await page.until(`${WAITING}.length === 0 && ${SCROLL}.innerText.includes("Only once please")`, 15_000), await page.ev(`[${WAITING}, ${BOX}.value, ${SCROLL}.innerText.slice(-200)]`));
    await idle();
    await page.until("false", 500);
    check("the thread has it once", (await arrived("Only once please")) === 1, await arrived("Only once please"));

    // The page goes away before the message has got through.
    const goOn = far.hold(/^POST .*\/send/);
    await write("Closed too early");
    await page.until(`${BOX}.value === ""`);
    await visit();
    goOn();
    await page.ready();
    check("a message whose page was closed right away arrives", await poll(async () => (await arrived("Closed too early")) > 0, 30_000));
    await idle();
    await page.until("false", 500);
    check("once", (await arrived("Closed too early")) === 1 && (await page.ev(`${WAITING}.length`)) === 0, await arrived("Closed too early"));

    // By itself.
    far.cut();
    await write("Goes out alone");
    await page.until(`${WAITING}.length === 1`);
    far.mend();
    check("nobody has to press anything", await page.until(`${WAITING}.length === 0`, 20_000), await page.ev(WAITING));
    check("and it is there", (await arrived("Goes out alone")) === 1);
    await idle();

    // Taken out, or for a thread that is gone.
    far.cut();
    await write("Never mind");
    await page.until(`${WAITING}.length === 1`);
    await page.click("[data-unsent-remove]");
    check("Remove takes it out", await page.until(`${WAITING}.length === 0`));
    far.mend();
    await page.until("false", 500);
    check("for good", (await arrived("Never mind")) === 0);
  } finally {
    far.close();
  }
}
