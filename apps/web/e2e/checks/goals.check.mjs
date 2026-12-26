// `/goal …` keeps the agent at work until a check says it is met, and the person can always see and stop it.
export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const [first, second] = threads;
  const line = "document.querySelector('[data-goal-line]')";
  const state = `${line}?.dataset.goalLine`;
  const idle = "!document.querySelector('[data-stop-turn-btn]')";
  const page = await chrome.page(sandbox.base);
  const open = async (id) => {
    await page.goto(`/?project=${project.id}&thread=${id}`);
    await page.until("document.querySelector('.nb-composer-input')");
    await page.settled();
  };
  const send = async (text) => {
    await page.click(".nb-composer-input");
    await page.type(text);
    await page.key("Enter");
  };
  const checks = () => sandbox.model.requests.filter((r) => JSON.stringify(r.messages).includes("<evidence>")).length;

  await open(first.id);
  check("no goal, no line", !(await page.ev(`!!${line}`)));
  await page.ev("window.__states=[];new MutationObserver(()=>{const s=document.querySelector('[data-goal-line]')?.dataset.goalLine;if(s&&s!==__states.at(-1))__states.push(s)}).observe(document.body,{subtree:true,childList:true,attributes:true,attributeFilter:['data-goal-line']});0");
  await send("/goal [[slow]] The parser tests pass");
  check("the goal is shown above the message box", await page.until(`${line}?.innerText.includes('The parser tests pass')`));
  check("a check sends the agent on", await page.until(`/Turn 2 of 20/.test(${line}.innerText)`, 15_000));
  check("and says what is missing", await page.until("document.body.innerText.includes('Not met yet: 2 tests still fail in the parser')"));
  await page.click("[aria-label='Pause the goal']");
  check("pause", await page.until(`${state}==='paused'`));
  check("lets the turn finish", await page.until(idle, 15_000));
  const states = await page.ev("window.__states");
  check("it never asked for the person in between", !states.includes("waiting"), states);
  const asked = checks();
  await open(first.id);
  check("it stays paused after loading the page again", (await page.ev(state)) === "paused" && checks() === asked);

  await page.click("[data-goal-line] button");
  await page.until(`${line}.querySelector('select')`);
  await page.ev(`(()=>{const s=${line}.querySelector('select');Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype,'value').set.call(s,'5');s.dispatchEvent(new Event('change',{bubbles:true}))})()`);
  await page.key("Escape");
  await page.click("[aria-label='Resume the goal']");
  check("resume counts from the start, with the new limit", await page.until(`/Turn 1 of 5/.test(${line}.innerText)`));
  const mode = "document.querySelector('[data-mode-control]').dataset.modeControl";
  await page.click("[data-mode-control]");
  await page.click("[data-mode-option=plan]");
  check("choosing Plan pauses it", await page.until(`${state}==='paused' && ${mode}==='plan'`));
  await page.until(idle, 15_000);
  // A plan can be ready by now, and its row moves this button in the moment of the click.
  await page.ev("document.querySelector(\"[aria-label='Resume the goal']\").click()");
  const builds = await page.until(`${state}==='working' && ${mode}==='build'`);
  check("and resuming it builds again", builds, await page.ev(`[${state}, ${mode}]`));

  await send("/goal clear");
  check("/goal clear takes it away", await page.until(`!${line}`));
  // The turn may be over already on a busy computer.
  await page.ev("document.querySelector('[data-stop-turn-btn]')?.click()");
  check("stop ends the turn", await page.until(idle));

  await open(second.id);
  await send("/goal [[say All tests pass]]");
  check("a goal that is met says so", await page.until(`${state}==='met'`, 15_000));
  check("in the conversation too", await page.until("document.body.innerText.includes('Goal met. All 40 tests pass')"));
  await send("Thanks");
  check("the next message leaves it behind", await page.until(`!${line}`));
  check("nothing broke", page.errors.length === 0, page.errors);
}
