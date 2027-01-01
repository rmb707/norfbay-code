// A disposable Tailscale CLI and Serve proxy. No calls against the real tailnet.
import { DatabaseSync } from "node:sqlite";
import { poll } from "../helpers.mjs";
import { mkdirSync, writeFileSync, renameSync } from "node:fs";
import { join } from "node:path";
import { tailscaleProxy } from "./devices.check.mjs";
export const options = {projects:1, threads:2, messages:0, opensPages:false, env:{NB_CODE_ALLOWED_LOGINS:"second@example.com"}};

export default async function ({sandbox, chrome, check}) {
  const bin=join(sandbox.home,".local/bin");
  mkdirSync(bin,{recursive:true});
  const ip = n => "100.64.0."+n;
  const status = {
    Self:{ID:"server",UserID:7,TailscaleIPs:[ip(2)]},User:{7:{LoginName:"owner@example.com"}},
    Peer:Object.fromEntries([3,4,5,6,7,8].map(n=>[n,{ID:"node"+n,UserID:7,HostName:"device "+n,TailscaleIPs:[ip(n)]}]))
  };
  // Every request claims the same login. Only the daemon's answers count.
  const who = n => ({Node:{StableID:"node"+n,User:n===4?9:7,Addresses:[ip(n)+"/32"],
    ...(n===5?{Tags:["tag:service"]}:{}),...(n===6?{Sharer:36}:{})},UserProfile:{ID:n===4?9:7,LoginName:"owner@example.com"}});
  writeFileSync(join(bin,"tailscale"),`#!/bin/sh
case "$1" in
  status) echo '${JSON.stringify(status)}';;
  whois) if [ "$3" = "${ip(3)}" ] && [ ! -f "$0.retried" ]; then touch "$0.retried"; exit 1; fi
    case "$3" in
    ${[3,4,5,6,8].map(n=>ip(n)+") echo '"+JSON.stringify(who(n))+"';;").join("\n    ")}
    *) exit 1;;
  esac;;
  *) exit 1;;
esac
`,{mode:0o755});
  await sandbox.restart("SIGTERM");
  const servers=[];
  const source = async (n,login) => {
    const proxy=await tailscaleProxy(sandbox,ip(n),true,login);
    servers.push(proxy);
    return async (path,body,key,headers={},method=body?"POST":"GET") => {
      const result=await fetch(proxy.base+path,{method,
        headers:{"Content-Type":"application/json",...(key?{"x-nb-key":key}:{}),...headers},
        body:typeof body==="string"?body:body?JSON.stringify(body):undefined});
      return {status:result.status,body:await result.json().catch(()=>null)};
    };
  };
  try {
    const from=await source(3);
    const ask="/api/key/ask";
    const a=await from(ask,{});
    check("verified owner signs in without a question",a.status===200 && a.body?.state==="allowed" && !!a.body.key,a.status);
    if (!a.body?.key) return;
    const key=a.body.key;
    check("normal browser access", (await from("/api/projects",null,key)).status===200);
    const known=await sandbox.api("GET","/api/devices");
    const row=known.devices.find(d=>d.id==="node3");
    check("owner trust does not grant programs or approvals",row?.trusted_by_owner && !row.programs && !row.approver && !known.waiting.length);
    const [{project, threads:[task, question]}] = sandbox.projects;
    check("a trusted browser cannot administer devices or review others without enrolling", (await Promise.all([
      from("/api/devices",null,key),
      from("/api/device-requests/test/decide",{number:"1234",allow:true},key)
    ])).every(r=>r.status===403));
    const open=["/api/secrets","/api/sign-ins",`/api/projects/${project.id}/keys`];
    for (const path of open) {
      const result=await from(path,null,key);
      check("no second approval for "+path,result.status===200,result.status);
      check("an identified agent gets no owner trust for "+path,(await from(path,null,key,{"x-nb-asker":"helper"})).status===401);
    }
    check("no second approval to change connectors",(await from(`/api/projects/${project.id}/connectors`,{},key,{},"PATCH")).body?.code!=="explicit_grant_required");
    const saved=await from("/api/sign-ins/import","url,username,password\nhttps://shop.example.com,ada,not-a-real-one\n",key,{"Content-Type":"text/csv"});
    const row2=(await from("/api/sign-ins",null,key)).body?.sign_ins?.find(s=>s.account==="ada");
    check("the owner imports and deletes a saved sign-in from their own device",saved.status===200 && !!row2 &&
      (await from("/api/sign-ins/"+row2.id,null,key,{},"DELETE")).status===200,[saved.status,saved.body]);
    check("an agent there cannot",(await from("/api/sign-ins/import","url,username,password\n",key,{"Content-Type":"text/csv","x-nb-asker":"helper"})).status===403);
    check("hooks and device administration stay on the computer",(await from("/api/hooks",{},key,{},"PUT")).status===403);
    await sandbox.api("PUT","/api/devices/node3/programs",{allowed:true});
    const table={"Content-Type":"text/csv"};
    check("Programs alone does not reach saved sign-ins' settings",(await from("/api/sign-ins/import","url,username,password\n","f".repeat(64),table)).status===403);
    check("the owner's browser still does",(await from("/api/sign-ins/import","url,username,password\nhttps://two.example.com,ada,not-real\n",key,table)).status===200);
    await sandbox.api("PUT","/api/devices/node3/programs",{allowed:false});
    const programs=async allowed=>(await from("/api/device-requests/programs",{allowed},key,{},"PUT")).body?.own_programs;
    check("a trusted browser switches Programs on its own device",await programs(true)===true && await programs(false)===false);
    const db = new DatabaseSync(join(sandbox.home,"nb-code.sqlite"));
    const page = await chrome.page(servers[0].base,"desktop",{key:null});
    try {
      db.prepare("INSERT INTO approvals (id,project_id,thread_id,tool_name,canonical_args_json,call_digest,reason,status,created_at) VALUES (?,?,?,'run_command','{}',?,?,'pending',?)")
        .run("appr_safe",project.id,task.id,"test_decision","Check a sandbox fixture",new Date().toISOString());
      await page.send("Page.navigate",{url:servers[0].base+"/?project="+project.id+"&thread="+task.id});
      await page.ready();
      check("a new owner browser enters without a pairing prompt",await page.ev(`!document.querySelector('[data-get-in]') && !!document.querySelector('.nb-composer-input')`));
      const approve = `[...document.querySelectorAll("button")].find(b=>b.offsetParent && b.innerText.trim()==="Approve and continue")`;
      await page.until(approve);
      await page.ev(`${approve}?.setAttribute("data-test-approve","")`);
      await page.click("[data-test-approve]");
      check("a person on that browser can approve a supervised sandbox step",await poll(()=>db.prepare("SELECT status FROM approvals WHERE id='appr_safe'").get()?.status === "approved"));
      const thread = "/api/threads/"+question.id;
      await sandbox.api("POST",thread+"/send",{content:"[[slow]] [[long]] Review the sample project"});
      await page.goto("/?project="+project.id+"&thread="+question.id);
      await page.until("document.querySelector('[data-work-rail-live]')");
      const answer=sandbox.api("POST",thread+"/ask",{question:"Which format?",options:["CSV","JSON"],timeout_secs:30});
      await page.until("document.querySelector('[data-question-option]')");
      await page.click("[data-question-option='1']");
      check("the trusted browser can answer the chat question",(await answer).answer==="JSON");
      await sandbox.api("POST",thread+"/stop");
      await page.ev(`window.dispatchEvent(new CustomEvent("nb-terminal-run",{detail:{command:"echo sandbox-$((40+2))"}}))`);
      check("terminal WebSocket runs a harmless command",await page.until(`document.querySelector('[data-terminal-pane][data-active="true"] .xterm-rows')?.innerText.includes("sandbox-42")`,20000));
      await page.key(",","m");
      await page.until("document.querySelector('[data-settings-tab=privacy]')");
      await page.click("[data-settings-tab=privacy]");
      check("saved secrets open without another approval",await page.until(`document.body.innerText.includes("No secrets yet")`) &&
        await page.ev(`!/explicit approval|nb open/.test(document.body.innerText)`));
      check("the trusted workspace has no page errors",!page.errors.length,page.errors);
      const notice={id:"desktop-upgrade",sound:false,way:"app"};
      await page.ev(`localStorage.setItem("nb-code-device",JSON.stringify(${JSON.stringify(notice)}))`);
      const subscribed=await from("/api/alerts/devices/"+notice.id,{name:"Test desktop",sound:false,push:null},key,{},"PUT");
      check("automatic browser registers desktop notifications",subscribed.status===200);
      await sandbox.api("PUT","/api/devices/node3/programs",{allowed:true});
      const link=await sandbox.api("POST","/api/devices/link");
      await page.send("Page.navigate",{url:servers[0].base+"/#allow="+link.address.split("#allow=")[1]});
      check("explicit approval refreshes the existing registration",await poll(async ()=>
        (await sandbox.api("GET","/api/alerts")).devices.some(d=>d.id===notice.id && d.name!=="Test desktop")));
      await sandbox.api("PUT","/api/devices/node3/programs",{allowed:false});

    } finally {
      db.close();
      await page.close();
    }
    const cli=join(bin,"tailscale");
    renameSync(cli,cli+".ok");
    try {
      writeFileSync(cli,`#!/bin/sh
if [ "$1" = whois ]; then exit 1; fi
exec "$0.ok" "$@"
`,{mode:0o755});
      await sandbox.restart("SIGTERM");
      check("a failed lookup denies the existing automatic grant",(await from("/api/projects",null,key)).status===401);
      const retry=await from(ask,{key},key);
      check("retry keeps the key without asking for manual approval",retry.status===503 &&
        !(await sandbox.api("GET","/api/devices")).waiting.length,retry.status);
    } finally {
      renameSync(cli+".ok",cli);
      await sandbox.restart("SIGTERM");
    }
    check("after recovery the original browser works again",(await from("/api/projects",null,key)).status===200);
    for(const n of [4,5,6]) check("account, tag or share refused "+n,(await (await source(n))(ask,{})).status===403);
    const extra=await source(4,"second@example.com");
    const asked=await extra(ask,{});
    check("a configured secondary login still requires human approval",asked.body?.state==="waiting");
    const pending=(await sandbox.api("GET","/api/devices")).waiting.find(w=>w.number===asked.body?.number && w.address===ip(4));
    await sandbox.api("POST","/api/devices/"+pending.id+"/allow");
    check("but it cannot change the owner's sign-ins",(await extra("/api/sign-ins/import","url,username,password\n",asked.body.key,{"Content-Type":"text/csv"})).status===403);
    check("the secondary login's explicit grant still works",(await extra("/api/projects",null,asked.body.key)).status===200);
    check("an identified agent cannot change Programs from an approved browser",
      (await extra("/api/device-requests/programs",{allowed:true},asked.body.key,{"x-nb-asker":"helper"},"PUT")).status===403);
    const foreign=await source(4,"different@example.com");
    check("unlisted users cannot connect",(await foreign(ask,{})).status===403);
    const unknown=await source(7);
    check("whois failure asks instead of trusting",(await unknown(ask,{})).body?.state==="waiting");
    const fresh=await source(8);
    check("agent tool gets no owner trust",(await fresh(ask,{},null,{"x-nb-asker":"helper"})).body?.state!=="allowed");
    check("Funnel gets no automatic access",(await fresh(ask,{},null,{"tailscale-funnel-request":"true"})).body?.state!=="allowed");
    await from("/api/device-requests/programs",{allowed:true},key,{},"PUT");
    await sandbox.api("PUT","/api/devices/node3/owner",{allowed:false});
    check("upgraded desktop keeps notifications after exclusion",
      (await sandbox.api("GET","/api/alerts")).devices.some(d=>d.id==="desktop-upgrade"));
    check("exclusion cuts off the earlier browser",(await from("/api/projects",null,key)).status===401 && (await from(ask,{})).body?.state!=="allowed");
    check("and the Programs switch it had turned on",!(await sandbox.api("GET","/api/devices")).devices.find(d=>d.id==="node3").programs);
    await sandbox.api("PUT","/api/devices/node3/owner",{allowed:true});
    check("restoring owner trust works", (await from(ask,{})).body?.state==="allowed");
    await sandbox.api("DELETE","/api/devices/node3");
    await sandbox.restart("SIGTERM");
    check("removal persists across restart",(await from(ask,{})).body?.state!=="allowed");
  } finally {await Promise.all(servers.map(p=>p.close()))}
}
