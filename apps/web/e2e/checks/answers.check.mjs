import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { sleep } from "../browser.mjs";

// A yes, a no or an answer given on a phone arrives exactly once: also over a lost network, a lost reply, a page that
// was closed while it sent and a restart of NB Code. What somebody else answered can't be answered again.
export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const at = (thread) => `/?project=${project.id}&thread=${thread.id}`;
  const phone = await chrome.page(sandbox.base, "phone");

  const database = (read) => {
    const open = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { timeout: 15_000 });
    open.exec("PRAGMA busy_timeout=5000");
    try { return read(open); } finally { open.close(); }
  };
  /** An agent wants to run something and waits for a yes. */
  const asks = (id, thread) => database((db) =>
    db.prepare("INSERT INTO approvals (id, project_id, thread_id, tool_name, canonical_args_json, call_digest, reason, status, created_at) VALUES (?,?,?,'run_command','{}',?,?,'pending',?)")
      .run(id, project.id, thread.id, `digest_${id}`, `Run the step ${id}`, new Date().toISOString()));
  const state = (id) => database((db) => db.prepare("SELECT status FROM approvals WHERE id=?").get(id).status);
  /** How often the thread's agent was told to go on. Once, however often the yes was sent. */
  const toldToGoOn = async (thread, id) => {
    const { messages } = await sandbox.api("GET", `/api/threads/${thread.id}/messages?limit=200`);
    return messages.filter((message) => message.content.includes(`digest_${id}`)).length;
  };
  const network = (offline) => phone.send("Network.emulateNetworkConditions", { offline, latency: 0, downloadThroughput: -1, uploadThroughput: -1 });
  const button = async (name) => {
    const found = `[...document.querySelectorAll('button')].find((b) => b.offsetParent && b.innerText.trim() === ${JSON.stringify(name)})`;
    if (!(await phone.until(found))) throw new Error(`no button "${name}"`);
    await phone.ev(`(document.querySelector('[data-pressed]')?.removeAttribute('data-pressed'), ${found}.setAttribute('data-pressed', ''))`);
    await phone.click("[data-pressed]");
  };
  const waiting = "document.querySelector('[data-answer-waiting]')";
  /** What the next page says about an answer that an earlier one still held. */
  const refused = "document.querySelector('[data-answer-refused]')";
  const nothingLeft = () => phone.until("!(localStorage.getItem('nb-code-answers') ?? '').includes('/api/')", 30_000);
  const open = async (thread, id) => {
    asks(id, thread);
    await phone.goto(at(thread));
  };
  /** What the page's own requests for a decision get back, or don't. */
  const meddle = (how) => phone.ev(`(() => {
    const real = window.fetch;
    let times = 0;
    window.decisions = [];
    window.fetch = async (input, init) => {
      if (!String(input).includes('/decide')) return real(input, init);
      times += 1;
      if (${JSON.stringify(how)} === 'never') return new Promise(() => {});
      const reply = await real(input, init);
      window.decisions.push(await reply.clone().json().catch(() => null));
      if (times === 1) throw new TypeError('Failed to fetch');
      return reply;
    };
  })()`);

  // The network is gone at the moment of the tap.
  await open(threads[0], "appr_network");
  await network(true);
  await button("Approve and continue");
  check("without a network the phone says that the answer hasn’t arrived", await phone.until(waiting));
  check("and NB Code has not been told anything", state("appr_network") === "pending", state("appr_network"));
  await network(false);
  check("it arrives by itself once the network is back", await phone.until(`!${waiting}`, 30_000) && (await nothingLeft()) && state("appr_network") === "approved", state("appr_network"));
  await sleep(1000);
  check("and the agent is told once", (await toldToGoOn(threads[0], "appr_network")) === 1, await toldToGoOn(threads[0], "appr_network"));

  // The yes arrives and the reply to it is lost.
  await open(threads[1], "appr_reply");
  await meddle("lost");
  await button("Approve and continue");
  check("a yes whose reply was lost is sent again", await phone.until("window.decisions.length === 2", 30_000), await phone.ev("window.decisions"));
  check("and NB Code says it has it already", (await phone.ev("window.decisions[1]?.again")) === true, await phone.ev("window.decisions[1]"));
  check("without telling the person anything went wrong", (await nothingLeft()) && !(await phone.ev(`!!${refused}`)));
  check("the agent is told once", (await toldToGoOn(threads[1], "appr_reply")) === 1, await toldToGoOn(threads[1], "appr_reply"));

  // The app is closed, or the device sleeps and takes the page away, before the yes got out.
  await open(threads[2], "appr_closed");
  await meddle("never");
  await button("Approve and continue");
  await sleep(300);
  check("a yes that never got out is not lost", state("appr_closed") === "pending" && (await phone.ev("localStorage.getItem('nb-code-answers')")).includes("appr_closed"));
  await phone.goto(at(threads[2]));
  check("the next time the page is open it is sent", await nothingLeft() && state("appr_closed") === "approved", state("appr_closed"));
  await sleep(1000);
  check("and the agent is told once", (await toldToGoOn(threads[2], "appr_closed")) === 1, await toldToGoOn(threads[2], "appr_closed"));

  // The page is opened again long after the yes was given.
  await open(threads[2], "appr_old");
  await meddle("never");
  await button("Approve and continue");
  await sleep(300);
  await phone.ev(`localStorage.setItem('nb-code-answers', localStorage.getItem('nb-code-answers').replace(/"at":\\d+/, '"at":1'))`);
  await phone.goto(at(threads[2]));
  check("a yes that waited for hours is not sent, and the person is told", (await phone.until("document.body.innerText.includes('within an hour')", 30_000)) && state("appr_old") === "pending", state("appr_old"));

  // NB Code restarts after the yes arrived and before the phone heard of it.
  await open(threads[3], "appr_restart");
  await phone.ev(`(() => {
    const real = window.fetch;
    window.fetch = async (input, init) => {
      if (!String(input).includes('/decide')) return real(input, init);
      await (await real(input, init)).arrayBuffer();
      await new Promise((resolve) => (window.restarted = resolve));
      window.fetch = real;
      throw new TypeError('Failed to fetch');
    };
  })()`);
  await button("Approve and continue");
  check("the yes arrives", await phone.until("window.restarted") && state("appr_restart") === "approved", state("appr_restart"));
  await sandbox.restart("SIGKILL");
  await phone.ev("window.restarted()");
  check("after a restart of NB Code the phone’s second try ends well", (await nothingLeft()) && !(await phone.ev(`!!${refused}`)), await phone.ev(`${refused}?.innerText ?? ''`));
  check("and the agent was told once", (await toldToGoOn(threads[3], "appr_restart")) === 1, await toldToGoOn(threads[3], "appr_restart"));

  // Answered on another screen while the phone was away.
  await open(threads[4], "appr_other");
  await network(true);
  await button("Deny");
  await sandbox.api("POST", "/api/approvals/appr_other/decide", { approved: true });
  await network(false);
  check("a no that comes after somebody’s yes is refused, and the person is told", await phone.until("document.body.innerText.includes('already answered')", 30_000));
  check("the yes stands", state("appr_other") === "approved" && (await nothingLeft()), state("appr_other"));

  // A question in the middle of a turn.
  const thread = sandbox.projects[1].threads[0];
  const card = "document.querySelector('[data-composer-shell] [data-question]')";
  const ask = async (question) => {
    await sandbox.api("POST", `/api/threads/${thread.id}/send`, { content: "[[slow]] [[long]] Set up the service" });
    await phone.goto(`/?project=${sandbox.projects[1].project.id}&thread=${thread.id}`);
    await phone.until("document.querySelector('[data-work-rail-live]')");
    const answer = sandbox.api("POST", `/api/threads/${thread.id}/ask`, { question, options: ["Postgres", "SQLite"], timeout_secs: 120 });
    await phone.until(card);
    return { answer };
  };
  let asked = await ask("Which database?");
  await network(true);
  await phone.click("[data-question-option='1']");
  check("an answer given without a network waits", await phone.until(waiting));
  await network(false);
  check("and reaches the agent", (await asked.answer).answer === "SQLite");
  check("once", await nothingLeft() && !(await phone.ev(`!!${refused}`)));
  await sandbox.api("POST", `/api/threads/${thread.id}/stop`);
  await sleep(700);

  asked = await ask("Which region?");
  const { request_id } = (await sandbox.api("GET", `/api/threads/${thread.id}/state`)).active_run.pending_input;
  await network(true);
  await phone.click("[data-question-option='1']");
  await sandbox.api("POST", `/api/threads/${thread.id}/input`, { request_id, answer: "Postgres" });
  check("the first answer counts", (await asked.answer).answer === "Postgres");
  await network(false);
  check("and the phone’s later one is refused, and the person is told", await phone.until("document.body.innerText.includes('no longer open')", 30_000));
  await sandbox.api("POST", `/api/threads/${thread.id}/stop`);

  check("the page raised no errors", phone.errors.every((error) => /Failed to (fetch|load)|ERR_INTERNET_DISCONNECTED|WebSocket|NetworkError/.test(error)), phone.errors.slice(0, 5));
}
