// Someone reads the beginning of a conversation while new messages come in. What they read stays on the page.
export const options = { projects: 1, threads: 2, messages: 28 };

export default async function ({ sandbox, chrome, check }) {
  const { project, threads } = sandbox.projects[0];
  const page = await chrome.page(sandbox.base);
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  const scroller = "document.querySelector('[data-timeline-scroll]')";
  const first = `document.querySelector('[data-timeline-item-id="seed_${threads[0].id}_0"]')`;
  await page.until(first, 15_000);
  await page.settled();
  // Up to the first message with the wheel, as a person does.
  for (let i = 0; i < 40 && (await page.ev(`${scroller}.scrollTop`)) > 0; i++) {
    await page.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: 800, y: 300, deltaX: 0, deltaY: -900 });
    await page.settled();
  }
  const top = () => page.ev(`${first} ? Math.round(${first}.getBoundingClientRect().top) : null`);
  const before = await top();
  for (let n = 1; n <= 3; n++) {
    await sandbox.api("POST", `/api/threads/${threads[0].id}/send`, { content: `[[say Answer ${n}.]]` });
    await page.until(`${scroller}.textContent.includes("Answer ${n}.") && !document.querySelector('[data-work-rail-live]')`, 15_000);
    await page.settled();
  }
  const after = await top();
  const came = await page.ev(`${scroller}.querySelectorAll('[data-timeline-item-id]').length`);
  check("the first message stays under the reader's eyes", before !== null && after !== null && Math.abs(after - before) <= 1 && came >= 34, { before, after, came });
  check("nothing asks to show what is already there", !(await page.ev("document.querySelector('[data-load-earlier]')")));
  check("no page errors", page.errors.length === 0, page.errors.join("; "));
}
