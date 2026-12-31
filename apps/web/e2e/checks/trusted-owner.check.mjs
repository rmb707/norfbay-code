// A disposable Tailscale CLI and Serve proxy. No calls against the real tailnet.
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tailscaleProxy } from "./devices.check.mjs";
export const options = {projects:1, threads:1, messages:0, opensPages:false};

export default async function ({sandbox, check}) {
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
  whois) case "$3" in
    ${[3,4,5,6,8].map(n=>ip(n)+") echo '"+JSON.stringify(who(n))+"';;").join("\n    ")}
    *) exit 1;;
  esac;;
  *) exit 1;;
esac
`,{mode:0o755});
  await sandbox.restart("SIGTERM");
  const servers=[];
  const source = async n => {
    const proxy=await tailscaleProxy(sandbox,ip(n));
    servers.push(proxy);
    return async (path,body,key,headers={}) => {
      const result=await fetch(proxy.base+path,{method:body?"POST":"GET",
        headers:{"Content-Type":"application/json",...(key?{"x-nb-key":key}:{}),...headers},
        body:body?JSON.stringify(body):undefined});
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
    check("no device management, secrets or supervised approval", (await Promise.all([
      from("/api/devices",null,key),from("/api/secrets",null,key),from("/api/approvals/test/decide",{},key),
      from("/api/device-requests/test/decide",{number:"1234",allow:true},key)
    ])).every(r=>r.status===403));
    for(const n of [4,5,6]) check("account, tag or share refused "+n,(await (await source(n))(ask,{})).status===403);
    const unknown=await source(7);
    check("whois failure asks instead of trusting",(await unknown(ask,{})).body?.state==="waiting");
    const fresh=await source(8);
    check("agent tool gets no owner trust",(await fresh(ask,{},null,{"x-nb-asker":"helper"})).body?.state!=="allowed");
    check("Funnel gets no automatic access",(await fresh(ask,{},null,{"tailscale-funnel-request":"true"})).body?.state!=="allowed");
    await sandbox.api("PUT","/api/devices/node3/owner",{allowed:false});
    check("exclusion cuts off the earlier browser",(await from("/api/projects",null,key)).status===401 && (await from(ask,{})).body?.state!=="allowed");
    await sandbox.api("PUT","/api/devices/node3/owner",{allowed:true});
    check("restoring owner trust works", (await from(ask,{})).body?.state==="allowed");
    await sandbox.api("DELETE","/api/devices/node3");
    await sandbox.restart("SIGTERM");
    check("removal persists across restart",(await from(ask,{})).body?.state!=="allowed");
  } finally {await Promise.all(servers.map(p=>p.close()))}
}
