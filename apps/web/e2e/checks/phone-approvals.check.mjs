// The existing Android bridge runs against a real daemon in a disposable sandbox.
import { readFileSync } from "node:fs";
import { get, request } from "node:http";
import { join } from "node:path";
import { tailscaleProxy } from "./devices.check.mjs";
export const options = { projects:1, threads:1, messages:0, env:{ NB_CODE_ALLOWED_LOGINS:"owner@example.com" } };

export default async function ({sandbox, chrome, check}) {
  const {api, base} = sandbox;
  const programGet = url => new Promise((resolve,reject) => {
    get(url, response => {response.resume();resolve(response.statusCode)}).on("error",reject);
  });
  const listTools = base => new Promise((resolve,reject) => {
    const req=request(base+"/api/mcp",{method:"POST",headers:{"Content-Type":"application/json"}},response=>{
      let data="";
      response.setEncoding("utf8");
      response.on("data",chunk=>data+=chunk);
      response.on("end",()=>{
        try {resolve({status:response.statusCode,tools:JSON.parse(data)?.result?.tools})}
        catch {reject(new Error("Unexpected MCP response "+response.statusCode))}
      });
    });
    req.on("error",reject);
    req.end(JSON.stringify({jsonrpc:"2.0",method:"tools/list",id:1,params:{}}));
  });
  const phone = await tailscaleProxy(sandbox,"100.64.0.9");
  const other = await tailscaleProxy(sandbox,"100.64.0.10");
  const app = await chrome.page(phone.base,"phone",{key:null});
  const requester = await chrome.page(other.base,"desktop",{key:null});
  const owner = await chrome.page(base);
  const bridge = readFileSync(new URL("../../../mobile/page.js",import.meta.url),"utf8").replace('"PERMISSION"', '"granted"');
  const settings = async page => {
    await page.key(",","m");
    await page.until("document.querySelector('[data-settings-tab=phone]')");
    await page.click("[data-settings-tab=phone]");
  };
  try {
    await programGet(phone.base+"/api/projects");
    const program=(await api("GET","/api/devices")).waiting.find(d=>d.is_program);
    await api("POST", "/api/devices/"+program.id+"/allow");
    await app.send("Page.addScriptToEvaluateOnNewDocument",{source:`
      window.shown=[];
      localStorage.setItem("nb-code-device",JSON.stringify({id:"test-phone",sound:false,way:null}));
      window.nbAndroid={postMessage(raw){
        const {id,name,message}=JSON.parse(raw);
        if (name==="nbNotify" && message.show) shown.push(message.show);
        queueMicrotask(()=>nbAndroid.onmessage({data:JSON.stringify({id,reply:true})}));
      }};

      ${bridge}`});
    await app.send("Page.bringToFront");
    await app.send("Page.navigate",{url:phone.base+"/"});
    await app.ready();
    check("program access alone cannot review requests", await programGet(phone.base+"/api/device-requests")===403);
    await settings(app);
    await app.until("document.querySelector('[data-phone-approval-code]')");
    check("program access alone does not expose the switch",await app.ev("!document.querySelector('[data-own-programs]')"));
    const {address}=await api("POST","/api/devices/link");
    await app.send("Page.navigate",{url:phone.base+"/#allow="+address.split("#allow=")[1]});
    await app.until("!location.hash && document.documentElement.dataset.nbReady==='1'");
    await settings(app);
    check("a one-time link upgrades a browser already admitted through Programs",
      await app.until("document.querySelector('[data-own-programs] [aria-checked=true]')"));
    await app.key("Escape");
    await owner.send("Page.bringToFront");
    await owner.goto("/");
    await settings(owner);
    await owner.click("[data-enable-phone-approvals]");
    await owner.until("document.querySelector('[data-enrollment-code]')");
    const code = await owner.ev("document.querySelector('[data-enrollment-code]').textContent");
    await app.send("Page.bringToFront");
    await settings(app);
    await app.until("document.querySelector('[data-phone-approval-code]')");
    await app.click("[data-phone-approval-code]");
    await app.type(code);
    await app.click("[data-phone-enroll]");
    check("the phone can enroll from the owner window",await app.until("document.querySelector('[data-phone-enrolled]')"));
    await app.click("[data-settings-tab=notifications]");
    const notices = '[role=switch][aria-label="Notifications"]';
    await app.until(`document.querySelector('${notices}') && !document.querySelector('${notices}').disabled`);
    await app.click(notices);
    check("the person enables app notifications",await app.until(`document.querySelector('${notices}')?.ariaChecked==="true"`));
    await app.key("Escape");
    await requester.send("Page.bringToFront");
    await requester.send("Page.navigate",{url:other.base+"/"});
    const number = "document.querySelector('[data-number]')?.textContent";
    await requester.until(`/^\\d{4}$/.test(${number})`);
    const match = await requester.ev(number);
    await app.send("Page.bringToFront");
    const prompt = "document.querySelector('[data-device-number]')?.textContent";
    check("phone shows the number of the other browser",await app.until(`${prompt}===${JSON.stringify(match)}`,12000));
    check("one native notification gives its number and opens review",await app.until(
      `shown.filter(n=>n.body.includes(${JSON.stringify(match)})&&n.path==="/?device-requests=1").length===1`));
    if(process.env.E2E_SHOTS) await app.shot(join(process.env.E2E_SHOTS,"phone-approval.jpg"));
    await app.key("Escape");
    await app.send("Page.bringToFront");
    await settings(app);
    check("deferring keeps the request in Settings",await app.until(
      `document.querySelector('[data-waiting-device]')?.innerText.includes(${JSON.stringify(match)})`));
    await app.key("Escape");
    await app.ev('window.__nbOpen("/?device-requests=1")');
    await app.until("document.querySelector('[data-allow-device]')");
    await app.click("[data-allow-device]");
    await requester.send("Page.bringToFront");
    check("the matched browser now enters",await requester.until("document.documentElement.dataset.nbReady==='1'",12000));
    check("a program on the other device did not get in",await programGet(other.base+"/api/projects")===403);
    check("the phone still cannot administer devices",await app.ev('fetch("/api/devices").then(r=>r.status)')===403);
    check("MCP is off before the person enables programs",(await listTools(other.base)).status===403);
    const inline = "document.querySelector('[data-allow-programs]')";
    check("an approved browser offers access in the workspace",await requester.until(inline,12000));
    // This phone has its own explicit approval. Switch Programs off and wait
    // for the response to that change before checking the other node's request.
    await app.send("Page.bringToFront");
    await settings(app);
    const phoneSwitch = "[data-own-programs] [role=switch]";
    await app.until(`document.querySelector('${phoneSwitch}[aria-checked=true]')`);
    await app.click(phoneSwitch);
    check("the other approved device has Programs off",await app.until(
      `document.querySelector('${phoneSwitch}[aria-checked=false]:enabled')`));
    await app.key("Escape");
    check("the other device does not see this program request",await app.ev("!document.querySelector('[data-program-request]')"));
    await requester.send("Page.bringToFront");
    await requester.click("[data-program-request] button:first-child");
    check("Not now leaves MCP off",await requester.until("!"+inline) && (await listTools(other.base)).status===403);
    await settings(requester);
    const selector='[data-own-programs] [role=switch]';
    const at=on=>requester.until(`document.querySelector('${selector}[aria-checked="${on}"]:enabled')`);
    check("an explicitly approved browser has its own Programs switch",await at(false));
    await requester.click(selector);
    check("the switch turns on",await at(true));
    const listed=await listTools(other.base);
    check("MCP tools/list works after opting in",listed.status===200 && listed.tools?.length>0,listed.status);
    if(process.env.E2E_SHOTS) await requester.shot(join(process.env.E2E_SHOTS,"own-programs.jpg"));
    await requester.click(selector);
    check("turning it back off refuses MCP again",await at(false) && (await listTools(other.base)).status===403);
    await requester.key("Escape");
    check("after disabling Programs a new request appears inline",await requester.until(inline,12000));
    if(process.env.E2E_SHOTS) await requester.shot(join(process.env.E2E_SHOTS,"inline-programs.jpg"));
    await requester.click("[data-allow-programs]");
    check("the inline decision enables MCP without opening Settings",await requester.until("!"+inline)
      && (await listTools(other.base)).tools?.length>0);
    check("no page errors",app.errors.length===0 && requester.errors.length===0,[...app.errors,...requester.errors]);
  } finally {
    await Promise.all([app.close(),requester.close(),owner.close()]);
    await Promise.all([phone.close(),other.close()]);
  }
}
