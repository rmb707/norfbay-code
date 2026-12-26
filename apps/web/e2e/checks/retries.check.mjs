// A turn the provider refused waits for another try, says when that is, and goes on when it has room again.
export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const page = await chrome.page(sandbox.base);
  const open = async (id) => {
    await page.goto(`/?project=${project.id}&thread=${id}`);
    await page.until("document.querySelector('.nb-composer-input')");
  };
  const say = async (text) => { await page.click(".nb-composer-input"); await page.type(text); await page.key("Enter"); };
  const waits = "document.querySelector('[data-turn-waits=rate_limit]')";
  const state = (id) => sandbox.api("GET", `/api/threads/${id}/state`);

  await open(threads[0].id);
  await say("[[error 429]] Build the page");
  check("a refused turn says when it is tried again", await page.until(`/Tries again at .*\\d+:\\d\\d/.test(${waits}?.innerText)`, 60_000));
  check("and offers to go on now or to stop", await page.ev(`!!${waits}.querySelector('[data-try-now]') && !!${waits}.querySelector('[data-stop-trying]')`));
  check("nothing says that it failed", await page.ev("!document.querySelector('[data-turn-failure]')"));
  const shot = process.env.E2E_SHOTS;
  if (shot) await page.shot(`${shot}/waits.jpg`);

  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  check("it still waits after the page is loaded again", await page.until(waits, 10_000));
  await page.click("[data-stop-trying]");
  check("stop ends the wait", await page.until(`!${waits} && document.querySelector('[data-turn-failure=rate_limit] [data-turn-retry]')`, 10_000));
  check("for the daemon too", (await state(threads[0].id)).retry === null);

  await open(threads[1].id);
  await say("[[error 429]] Build the page");
  await page.until(waits, 60_000);
  await say("Never mind, [[think]] tell me the plan");
  check("a newer message takes its place", await page.until("document.querySelector('[data-timeline-scroll]').innerText.includes('Here is the plan')", 15_000));
  check("and nothing waits any more", (await page.until(`!${waits}`)) && (await state(threads[1].id)).retry === null);

  await open(threads[3].id);
  await say("@review [[error 429]] look at the page");
  const helper = "document.querySelector('[data-crew-at-work=review]')";
  check("a refused helper says when it is tried again", await page.until(`/Tries again at .*\\d+:\\d\\d/.test(${helper}?.innerText) && !!${helper}.querySelector('[data-crew-try-now]')`, 60_000));
  if (shot) await page.shot(`${shot}/helper.jpg`);
  await page.click("[data-crew-stop]");
  check("and can be stopped", await page.until(`!${helper}`, 10_000));

  await open(threads[2].id);
  await say("[[error 401]] Build the page");
  check("a refused key is not tried again", await page.until("document.querySelector('[data-turn-failure=sign_in]')", 20_000) && (await state(threads[2].id)).retry === null);
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
