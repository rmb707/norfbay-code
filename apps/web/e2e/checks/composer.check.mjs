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
    if (size === "phone") {
      check("phone: the resting prompt is centered on the model button", await page.ev(`(() => {
        const field = document.querySelector(".nb-composer-input"), model = document.querySelector("[data-model-picker-trigger]").getBoundingClientRect();
        const center = field.getBoundingClientRect().top + parseFloat(getComputedStyle(field).paddingTop) + parseFloat(getComputedStyle(field, "::placeholder").lineHeight) / 2;
        return Math.abs(center - model.top - model.height / 2) <= 1;
      })()`));
      check("phone: the steering prompt fits beside the model", await page.ev(`(() => {
        const box = document.querySelector(".nb-composer-input"), style = getComputedStyle(box, "::placeholder");
        const context = document.createElement("canvas").getContext("2d");
        context.font = style.font;
        return context.measureText(box.placeholder).width <= box.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
      })()`));
    }
    await page.click(".nb-composer-input");
    const writing = await height();
    if (size === "phone") {
      check("phone: tapping opens the field above the controls before typing", writing > before && await page.ev(`(() => {
        const rect = s => document.querySelector(s).getBoundingClientRect();
        const field = rect(".nb-composer-input"), row = rect("[data-composer-toolbar]");
        return field.width >= row.width - 24 && ["[data-composer-more]", "[data-model-picker-trigger]", "[data-stop-turn-btn]"]
          .every(s => rect(s).top >= field.bottom && rect(s).height >= 44);
      })()`));
    }
    await page.type("hello");
    const expected = size === "phone" ? writing : before;
    check(`${size}: typing while it runs keeps the writing height`, (await height()) === expected, [expected, await height()]);
    check(`${size}: Send takes that place, and there is one button`, (await place("[data-steer-button]"))?.split(",")[2] === sendAt.split(",")[2] && !(await place("[data-stop-turn-btn]")), [sendAt, await place("[data-steer-button]")]);
    await page.click("[data-send-menu-btn]");
    check(`${size}: Stop is in the menu beside it`, await page.until("document.querySelector('[data-send-option=stop]')"));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/composer-menu-${size}.jpg`);
    await page.key("Escape");
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/composer-${size}.jpg`);
    await page.click(".nb-composer-input");
    for (let i = 0; i < 5; i++) await page.key("Backspace"); // Drafts are kept, so leave none for the next size.

    if (size === "phone") {
      const blur = () => page.ev("document.querySelector('.nb-composer-input').blur()");
      await blur();
      check("phone: an empty field folds back to one row", (await height()) === before);
      await page.click(".nb-composer-input");
      await page.click("[data-model-picker-trigger]");
      check("phone: the model still opens with an empty field focused", await page.until("document.querySelector('[data-model-picker-dialog]')"));
      await page.key("Escape");
      await page.click(".nb-composer-input");
      await page.type("Next");
      await blur();
      check("phone: a short draft stays full width without focus", (await height()) === writing);
      await page.click(".nb-composer-input");
      await page.type(" check the alignment on a small screen.".repeat(3));
      check("phone: more lines grow the field", (await height()) > writing);
    }

    await page.goto(at(threads.at(-1).id));
    await page.settled();
    const outside = await page.ev(`(()=>{const box=document.querySelector('.nb-composer-input').closest('[data-composer-width] > *').getBoundingClientRect();return [...document.querySelectorAll('[data-composer-width] button')].filter(b=>{const r=b.getBoundingClientRect();return r.width&&(r.left<box.left-1||r.right>box.right+1)}).map(b=>b.ariaLabel||b.innerText)})()`);
    check(`${size}: a new thread's controls stay inside the box`, outside.length === 0, outside);
    await page.close();
  }
}
