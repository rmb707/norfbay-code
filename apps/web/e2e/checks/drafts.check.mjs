// Nothing typed, pasted or attached may be lost: not by changing threads, reloading, sending early or a failed send.
export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const [first, second] = threads;
  const at = (id) => `/?project=${project.id}&thread=${id}`;
  const box = "document.querySelector('.nb-composer-input')";
  const long = Array.from({ length: 30 }, (_, i) => `log line ${i}`).join("\n");
  const page = await chrome.page(sandbox.base);
  const open = async (id) => {
    await page.goto(at(id));
    await page.until(box);
  };
  /** Opens a thread the way a person does, without loading the page again. */
  const switchTo = async (id) => {
    await page.click(`[data-thread-id='${id}']`);
    await page.until(`location.search.includes('${id}')`);
    await page.settled();
  };
  const paste = (text) =>
    page.ev(`(()=>{const d=new DataTransfer();d.setData('text/plain',${JSON.stringify(text)});${box}.focus();${box}.dispatchEvent(new ClipboardEvent('paste',{clipboardData:d,bubbles:true,cancelable:true}))})()`);
  const attach = (...names) =>
    page.ev(`(()=>{const i=document.querySelector('[data-composer-shell] input[type=file]');const d=new DataTransfer();for(const n of ${JSON.stringify(names)})d.items.add(new File(['x'],n,{type:'text/plain'}));i.files=d.files;i.dispatchEvent(new Event('change',{bubbles:true}))})()`);
  /** Holds uploads (or sends) until released, or makes them fail. */
  const intercept = (part, mode) =>
    page.ev(`(()=>{window.__real??=window.fetch;window.fetch=async(u,o)=>{if(String(u).includes('${part}')&&(o?.method==='POST')){if('${mode}'==='fail')return new Response(JSON.stringify({error:'No room left on this computer'}),{status:507,headers:{'content-type':'application/json'}});await new Promise(r=>window.__release=r)}return window.__real(u,o)}})()`);
  const chips = () => page.ev("[...document.querySelectorAll('[data-composer-attachment],[data-pasted-snippet-chip]')].map(e=>e.innerText.split('\\n')[0])");
  const text = () => page.ev(`${box}.value`);
  const sent = () => page.requests.filter((r) => r.method === "POST" && /\/(send|steer|thoughts)\b/.test(r.url));

  await open(first.id);
  await page.click(".nb-composer-input");
  await page.type("half a thought");
  await paste(long);
  check("a long paste becomes a chip", await page.until("document.querySelector('[data-pasted-snippet-chip]')"));
  await switchTo(second.id);
  check("another thread starts empty", (await text()) === "" && (await chips()).length === 0, [await text(), await chips()]);
  await switchTo(first.id);
  await page.until(`${box}.value`);
  check("coming back finds the text and the paste", (await text()) === "half a thought" && (await chips()).length === 1, [await text(), await chips(), await page.ev("location.href + ' ' + document.title")]);
  await open(first.id);
  check("so does loading the page again", (await text()) === "half a thought" && (await chips()).length === 1, [await text(), await chips()]);

  await intercept("/api/fs/attachments", "hold");
  await attach("notes.txt");
  await page.until("document.querySelector('[data-composer-attachment][aria-busy]')");
  await page.click(".nb-composer-input");
  await page.key("Enter");
  check("sending early waits for the upload", sent().length === 0 && (await text()) === "half a thought", sent());
  check("and says so", (await page.ev("document.querySelector('[data-send-button]').ariaLabel")) === "Cancel sending");
  await page.ev("window.__release()");
  check("then sends the text, the paste and the file", await page.until(`${box}.value===''`));
  await page.until("document.querySelectorAll('[data-composer-attachment]').length===0");
  await page.until("document.querySelector('[data-stop-turn-btn]') || performance.getEntriesByType('resource').some(r=>/\\/send/.test(r.name))");
  const body = sent()[0]?.body ?? "";
  check("with nothing missing", ["half a thought", "log line 29", "notes.txt"].every((part) => body.includes(part)), body.slice(0, 300));

  await open(second.id);
  await intercept("/api/fs/attachments", "hold");
  await attach("plan.txt");
  await page.until("document.querySelector('[data-composer-attachment][aria-busy]')");
  await switchTo(first.id);
  check("a file being uploaded stays with its thread", (await chips()).length === 0, await chips());
  await page.ev("window.__release()");
  await page.until("performance.getEntriesByType('resource').some(r=>r.name.includes('/api/fs/attachments'))");
  await switchTo(second.id);
  check("and is there when you return", await page.until("document.querySelector('[data-composer-attachment]:not([aria-busy])')?.innerText.includes('plan.txt')"), await chips());

  await intercept("/api/fs/attachments", "fail");
  await page.click(".nb-composer-input");
  await page.type("keep me");
  const before = sent().length;
  await attach("big.txt");
  await page.key("Enter");
  await page.until("document.body.innerText.includes('No room left')");
  check("a failed upload explains itself", await page.ev("document.body.innerText.includes(\"Couldn't attach big.txt\")"));

  await open(threads[2].id);
  await page.ev(`(()=>{const i=document.querySelector('[data-composer-shell] input[type=file]');const d=new DataTransfer();d.items.add(new File([new Uint8Array(21*1024*1024)],'video.bin'));for(let n=0;n<18;n++)d.items.add(new File(['x'],n+'.txt'));i.files=d.files;i.dispatchEvent(new Event('change',{bubbles:true}))})()`);
  check("every file that was left out is told", await page.until("['first 16 of 19', 'over 20 MB'].every((part) => document.querySelector('[data-hud-toast]')?.innerText.includes(part))"), await page.ev("document.querySelector('[data-hud-toast]')?.innerText"));

  await open(second.id);
  await page.ev(`${box}.value.length`);
  check("composing characters never sends", await page.ev(`(()=>{const b=${box};b.focus();let seen=0;const on=()=>seen++;document.getElementById('root').addEventListener('keydown',on);b.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',keyCode:229,bubbles:true,cancelable:true}));b.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',isComposing:true,bubbles:true,cancelable:true}));document.getElementById('root').removeEventListener('keydown',on);return seen})()`) === 0);
  check("nothing else was sent", sent().length <= before + 1, sent().length - before);
  check("nothing is logged as an error", page.errors.filter((e) => !/507/.test(e)).length === 0, page.errors.slice(0, 3));
  await page.close();

  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto(at(threads.at(-1).id));
  await phone.until(box);
  await phone.click(".nb-composer-input");
  await phone.type("- one");
  await phone.key("Enter");
  check("phone: return starts the next line of a list", (await phone.ev(`${box}.value`)) === "- one\n- ", await phone.ev(`${box}.value`));
  await phone.close();
}
