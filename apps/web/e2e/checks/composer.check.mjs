// The message box: one steady row of controls, and nothing outside its edges.
export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const [thread] = threads;
  const at = (id) => `/?project=${project.id}&thread=${id}`;
  const live = { type: "meta", provider_id: "mock", model: "mock-1", started: true };

  for (const size of ["desktop", "laptop", "phone"]) {
    const page = await chrome.page(sandbox.base, size);
    const height = () => page.ev("document.querySelector('.nb-composer-input').closest('[data-composer-width] > *').getBoundingClientRect().height");
    await page.goto(at(thread.id));
    await page.settled();
    const before = await height();
    const place = (what) => page.ev(`(()=>{const b=document.querySelector('${what}')?.getBoundingClientRect();return b && [b.x,b.y,b.width].map(Math.round).join()})()`);
    const sendAt = await place("[data-send-button]");
    await page.emit(thread.id, live);
    check(`${size}: the stop button appears`, await page.until("document.querySelector('[data-stop-turn-btn]')"));
    check(`${size}: where the send button was`, (await place("[data-stop-turn-btn]")) === sendAt && !(await place("[data-send-button]")), [sendAt, await place("[data-stop-turn-btn]")]);
    check(`${size}: starting a turn doesn't change the box's height`, (await height()) === before, [before, await height()]);
    await page.click(".nb-composer-input");
    await page.type("hello");
    check(`${size}: neither does typing while it runs`, (await height()) === before, [before, await height()]);
    check(`${size}: Send takes that place, and there is one button`, (await place("[data-steer-button]"))?.split(",")[2] === sendAt.split(",")[2] && !(await place("[data-stop-turn-btn]")), [sendAt, await place("[data-steer-button]")]);
    await page.click("[data-send-menu-btn]");
    check(`${size}: Stop is in the menu beside it`, await page.until("document.querySelector('[data-send-option=stop]')"));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/composer-menu-${size}.jpg`);
    await page.key("Escape");
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/composer-${size}.jpg`);
    await page.click(".nb-composer-input");
    for (let i = 0; i < 5; i++) await page.key("Backspace"); // Drafts are kept, so leave none for the next size.

    await page.goto(at(threads.at(-1).id));
    await page.settled();
    const outside = await page.ev(`(()=>{const box=document.querySelector('.nb-composer-input').closest('[data-composer-width] > *').getBoundingClientRect();return [...document.querySelectorAll('[data-composer-width] button')].filter(b=>{const r=b.getBoundingClientRect();return r.width&&(r.left<box.left-1||r.right>box.right+1)}).map(b=>b.ariaLabel||b.innerText)})()`);
    check(`${size}: a new thread's controls stay inside the box`, outside.length === 0, outside);
    await page.close();
  }
}
