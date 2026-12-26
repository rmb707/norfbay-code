// An automation can be created, edited, run and deleted, times are shown in the reader's own zone,
// and closing a changed form asks first.
export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const page = await chrome.page(sandbox.base);
  await page.send("Emulation.setTimezoneOverride", { timezoneId: "Asia/Kolkata" });
  await page.goto(`/?project=${sandbox.projects[0].project.id}`);
  const dialog = "document.querySelector('[role=dialog]')";
  const text = `(${dialog}?.innerText??'')`;
  const press = async (label) => {
    await page.until(`(()=>{document.querySelectorAll('[data-press]').forEach(e=>delete e.dataset.press);const b=[...${dialog}.querySelectorAll('button:enabled')].find(e=>(e.ariaLabel||e.innerText).trim()===${JSON.stringify(label)});if(b)b.dataset.press='1';return b})()`);
    await page.click("[data-press]");
  };
  const fill = async (label, value) => {
    await page.ev(`(()=>{const l=[...${dialog}.querySelectorAll('label')].find(l=>l.firstChild.textContent===${JSON.stringify(label)});l.querySelector('input,textarea').focus();l.querySelector('input,textarea').select()})()`);
    await page.type(value);
  };
  const stored = async () => (await sandbox.api("GET", "/api/automations")).automations;

  await page.key("k", "m");
  await page.until(dialog);
  await page.type("automations");
  await page.key("Enter");
  check("the command palette opens automations", await page.until("document.querySelector('[data-automation-idea]')"));
  await page.click("[data-automation-idea=pull_request]");
  const value = (label) => `[...${dialog}.querySelectorAll('label')].find(l=>l.firstChild.textContent===${JSON.stringify(label)})?.querySelector('input,textarea')?.value`;
  check("an example fills in the form and saves nothing", await page.until(`${value("Title")}==='Review new pull requests' && ${value("Prompt")}.startsWith('Review this')`) && !(await stored()).length);
  await page.key("Escape");
  await page.until("document.querySelector('[data-new-automation]')");

  await press("New");
  for (const day of ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]) await press(day);
  check("the last day can't be turned off", await page.ev(`[...${dialog}.querySelectorAll('[aria-pressed=true]')].some(b=>b.innerText==='Sat')`));
  for (const day of ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri"]) await press(day);
  await press("Create");
  check("an unfinished form says what is missing", await page.until(`${dialog}.querySelector('[role=alert]')?.innerText.includes('Add a title and a prompt')`));
  await fill("Title", "Morning triage");
  await fill("Prompt", "Say hello");
  await press("Create");
  check("the new automation is listed", await page.until(`${text}.includes('Morning triage')`));

  const [made] = await stored();
  const { utc_offset_minutes: offset } = await sandbox.api("GET", "/api/automations");
  const here = new Date(made.next_run_at).toLocaleTimeString("en-US", { timeZone: "Asia/Kolkata", hour: "numeric", minute: "2-digit" });
  check("the next run is in the reader's time zone", await page.ev(`${text}.replace(/\\u202f/g,' ').includes(${JSON.stringify(here.replace(/\u202f/g, " "))})`), here);
  check("a different clock is pointed out", offset === 330 || await page.ev(`/clock is [\\d.]+ hours? (ahead of|behind) yours/.test(${text})`));

  await press("Edit Morning triage");
  await page.key("Escape");
  check("Escape leaves an unchanged form", await page.until("document.querySelector('[data-new-automation]')"));
  await press("Edit Morning triage");
  await fill("Title", "Evening triage");
  await page.key("Escape");
  check("Escape asks before it drops a change", await page.until(`${text}.includes('Discard your changes?')`));
  await page.key("Escape");
  check("and Escape again keeps editing", await page.until(`!${text}.includes('Discard your changes?')&&!!document.querySelector('[data-automation-form]')`));
  await press("Save");
  check("an edit is saved and keeps the next run", await page.until(`${text}.includes('Evening triage')`) && (await stored())[0].next_run_at === made.next_run_at);

  await press("Run Evening triage now");
  check("a run shows up in the list", await page.until(`${text}.includes('Running now')`));
  const [{ runs: [run] }] = await stored();
  let reply;
  for (let i = 0; i < 100 && !reply; i++) {
    reply = (await sandbox.api("GET", `/api/threads/${run.thread_id}/state`)).timeline.find((item) => item.role === "assistant");
    await new Promise((resolve) => setTimeout(resolve, 80));
  }
  check("the run gets its reply", Boolean(reply?.content.includes("Here is the plan")));

  await press("Delete Evening triage");
  check("deleting asks first", (await stored()).length === 1);
  await press("Delete");
  check("an automation can be deleted", await page.until("document.querySelector('[data-automation-idea]')") && !(await stored()).length);
  await page.key("Escape");
  check("Escape closes the list", await page.until(`!${dialog}`));
  check("nothing is logged as an error", !page.errors.length, page.errors.slice(0, 3));
}
