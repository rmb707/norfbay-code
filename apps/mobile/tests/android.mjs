// Taps through the Android app on a running emulator, with the cases of the iOS test (`apps/ios/tests/ui/Tour.swift`).
//   node apps/mobile/tests/computer.mjs                      start this first, and anew for each run
//   cd apps/android && ./gradlew installDebug && cd ../..
//   node apps/mobile/tests/android.mjs [folder] [pictures]   "pictures" takes the ones for the store and nothing else
// ANDROID_SERIAL picks the emulator. It forgets everything the app knew, so never point it at a person's own device.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const APP = "com.norfbay.nbcode";
const [folder, only] = process.argv.slice(2);
if (folder) mkdirSync(folder, { recursive: true });

const adb = (...args) => execFileSync("adb", args, { maxBuffer: 64 << 20, stdio: ["ignore", "pipe", "pipe"] });
const shell = (command) => adb("shell", command).toString();
assert.match(shell("getprop ro.kernel.qemu; getprop ro.boot.qemu"), /1/, "this is for an emulator only");

const computer = async (step) => {
  const reply = await fetch(`http://127.0.0.1:7441/${step}`);
  assert.equal(reply.status, 200, `the computer failed at ${step}: ${await reply.clone().text()}`);
  return reply.json();
};

/** The message box. Android doesn't tell what its placeholder says, so it is known by its kind. */
const BOX = "[text field]";
/** What is on the screen, with the middle of each thing. */
const screen = () => {
  let xml = "";
  try {
    xml = adb("exec-out", "uiautomator", "dump", "/dev/tty").toString();
  } catch {
    // A screen that never stands still has nothing to say this time.
  }
  return [...xml.matchAll(/<node [^>]*>/g)].map(([node]) => {
    const of = (name) => node.match(new RegExp(` ${name}="([^"]*)"`))?.[1] ?? "";
    const [left, top, right, bottom] = of("bounds").match(/\d+/g) ?? [0, 0, 0, 0];
    const kind = of("class").endsWith(".EditText") ? BOX : "";
    return { says: `${of("text")} ${of("content-desc")} ${of("hint")}${kind}`, x: (+left + +right) / 2, y: (+top + +bottom) / 2 };
  });
};
const look = (text) => screen().find((one) => (text instanceof RegExp ? text.test(one.says) : one.says.includes(text)));
const find = async (text, seconds = 30) => {
  for (const until = Date.now() + seconds * 1000; Date.now() < until; await sleep(500)) {
    const found = look(text);
    if (found) return found;
  }
  throw new Error(`"${text}" never appeared. On screen: ${screen().map((one) => one.says.trim()).filter(Boolean).join(" | ").slice(0, 600)}`);
};
const tap = async (text, seconds) => {
  const { x, y } = await find(text, seconds);
  shell(`input tap ${Math.round(x)} ${Math.round(y)}`);
};
const shot = async (name) => {
  await sleep(1500);
  if (folder) writeFileSync(join(folder, `${name}.png`), adb("exec-out", "screencap", "-p"));
};

const launch = () => shell(`am start -W -n ${APP}/.MainActivity`);
const stop = () => shell(`am force-stop ${APP}`);
/** As on a device that has never had the app open. */
const fresh = () => {
  shell(`pm clear ${APP}`);
  shell(`pm grant ${APP} android.permission.POST_NOTIFICATIONS`);
};
const pair = async () => {
  const { address } = await computer("link");
  fresh();
  shell(`am start -W -a android.intent.action.VIEW -d 'nbcode://connect?url=${encodeURIComponent(address)}' ${APP}`);
  // The app asks before it takes a link to a computer it doesn't know. The button, not the question.
  await tap(/^connect\s*$/i);
  await find(BOX, 90);
};

/** Waits until the request is decided, and checks that the agent was told that often and no more. */
const arrives = async (id, status, told = 1) => {
  for (const until = Date.now() + 60_000; Date.now() < until; await sleep(1000)) {
    if ((await computer(`approval?id=${id}`)).status === status) break;
  }
  await sleep(3000);
  assert.deepEqual(await computer(`approval?id=${id}`), { status, told }, `the request "${id}"`);
  console.log(`ok   ${id}: ${status}, the agent was told ${told} time`);
};

async function demo() {
  fresh();
  launch();
  await find("Try the Demo");
  await shot("welcome");
  await tap("Try the Demo");
  await find("Nothing is sent", 10);
  await find("Approve and continue", 90);
  await shot("demo-approval");
  await tap("Approve and continue");
  await find("nothing was really run");
  await shot("demo-approved");
  console.log("ok   the demo is marked as one and takes a yes");
}

async function approvals() {
  await computer("net?mode=on");
  await pair();
  await shot("paired");

  // A file the page makes is saved on the device.
  shell("rm -f /sdcard/Download/*.md");
  await tap("Show sidebar");
  await tap("Actions for Offline tiles for the map");
  await tap("Export as Markdown");
  for (const until = Date.now() + 20_000; !shell("ls /sdcard/Download").includes(".md"); await sleep(500)) assert(Date.now() < until, "the thread was not saved");
  console.log("ok   an exported thread is saved to Downloads");
  stop();
  launch();
  await find(BOX, 90);

  // The network is gone at the moment of the tap, and the device goes to sleep.
  await computer("ask?id=lost");
  await find("Approve and continue");
  await computer("net?mode=off");
  await tap("Approve and continue");
  await find("arrived");
  await shot("waiting");
  assert.equal((await computer("approval?id=lost")).status, "pending");
  shell("input keyevent HOME; input keyevent SLEEP");
  await sleep(5000);
  await computer("net?mode=on");
  shell("input keyevent WAKEUP; wm dismiss-keyguard");
  launch();
  await arrives("lost", "approved");

  // The page still reaches the app after that sleep: its settings open the app's own screen.
  await tap("Show sidebar");
  await tap(/^\s*Settings\s*$/);
  await tap("Phone and tablet");
  await tap(/^Open\s*$/);
  await find("Report an AI Answer", 10);
  console.log("ok   after a sleep the page still reaches the app");
  stop();
  launch();
  await find(BOX, 90);

  // The app is closed before the answer got out.
  await computer("ask?id=closed");
  await find("Approve and continue");
  await computer("net?mode=off");
  await tap("Approve and continue");
  await find("arrived");
  stop();
  await computer("net?mode=on");
  launch();
  await arrives("closed", "approved");

  // The answer arrives, its reply doesn't, and NB Code restarts.
  await computer("ask?id=reply");
  await find("Approve and continue", 60);
  await computer("net?mode=lose");
  await tap("Approve and continue");
  await arrives("reply", "approved");
  await computer("restart");
  await sleep(8000);
  assert.equal(look("was not taken"), undefined, "a lost reply is not a problem of the person");
  await arrives("reply", "approved");

  // Somebody else answers while this device has no network.
  await computer("ask?id=elsewhere");
  await find("Deny", 60);
  await computer("net?mode=off");
  await tap("Deny");
  await computer("decide?id=elsewhere&approved=true");
  await computer("net?mode=on");
  await find("already answered", 40);
  await shot("refused");
  assert.equal((await computer("approval?id=elsewhere")).status, "approved");
  console.log("ok   a late no is refused and the person is told");

  // Text shared from another app lands in the message box, and is not sent by itself.
  shell(`am start -W -a android.intent.action.SEND -t text/plain --es android.intent.extra.TEXT 'Shared-trail-note' -n ${APP}/.ShareActivity`);
  await tap(/^\s*Add to Message/i);
  await find("Shared-trail-note", 40);
  await shot("shared");
  console.log("ok   shared text waits in the message box");
}

/** The paired computer, and the demo: a page of the app that is no computer in the list. */
const COMPUTER = "http://127.0.0.1:7440", DEMO = "https://demo.localhost";

/** Runs a script in the page that is shown. Only a debug build lets a computer do that. */
const inPage = async (origin, script) => {
  adb("forward", "tcp:7442", `localabstract:webview_devtools_remote_${shell(`pidof ${APP}`).trim()}`);
  const pages = await (await fetch("http://127.0.0.1:7442/json")).json();
  const page = pages.find((one) => one.url.startsWith(origin));
  assert(page, `no page of ${origin} is shown`);
  const socket = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((open, fail) => Object.assign(socket, { onopen: open, onerror: fail }));
  const answer = new Promise((done) => (socket.onmessage = ({ data }) => done(JSON.parse(data).result)));
  const params = { expression: script, awaitPromise: true, returnByValue: true, userGesture: true };
  socket.send(JSON.stringify({ id: 1, method: "Runtime.evaluate", params }));
  const { result, exceptionDetails } = await answer;
  socket.close();
  assert(!exceptionDetails, JSON.stringify(exceptionDetails));
  return result.value;
};

/** Any app, and any website with an `intent:` link, can send what a tapped notice sends. */
async function strangers() {
  const forge = (origin) =>
    shell(`am start -W -a android.intent.action.VIEW -c android.intent.category.BROWSABLE -d nbcode://notice --es origin ${origin} --es path / -n ${APP}/.MainActivity`);
  await pair();
  // The same server by another name, which the app doesn't know.
  forge("http://localhost:7440");
  await find("Connect to this computer?", 10);
  await tap(/^cancel\s*$/i);
  assert.doesNotMatch(shell(`run-as ${APP} cat shared_prefs/computers.xml`), /localhost/, "a computer nobody said yes to is not kept");
  stop();
  forge(COMPUTER);
  await find(BOX, 90);
  assert.equal(look("Connect to this computer?"), undefined, "a known computer opens without a question");
  console.log("ok   only a known computer is opened without a question");
}

/** The microphone and the camera, with Android's own permission given before. */
async function senses() {
  const listens = (origin) => inPage(origin, `navigator.mediaDevices.getUserMedia({ audio: true }).then(() => "yes", (error) => error.name)`);
  const offersCamera = async (origin) => {
    await inPage(origin, `{ const field = document.createElement("input"); field.type = "file"; field.accept = "image/*"; field.click(); }`);
    await sleep(2000);
    const isOffered = !!look("Take a photo");
    shell("input keyevent BACK");
    await sleep(1000);
    return isOffered;
  };
  const allow = () => ["RECORD_AUDIO", "CAMERA"].forEach((name) => shell(`pm grant ${APP} android.permission.${name}`));

  await pair();
  allow();
  assert.notEqual(await listens(COMPUTER), "NotAllowedError");
  assert.equal(await offersCamera(COMPUTER), true, "a computer in the list is offered the camera");
  fresh();
  allow();
  launch();
  await tap("Try the Demo");
  await find("Approve and continue", 90);
  assert.equal(await listens(DEMO), "NotAllowedError", "no microphone for a page that is no computer in the list");
  assert.equal(await offersCamera(DEMO), false, "no camera for a page that is no computer in the list");
  console.log("ok   the microphone and the camera are only for computers in the list");
}

/** Removing a computer takes everything its page kept with it, the key that lets this device in first of all. */
async function removing() {
  const kept = () =>
    inPage(COMPUTER, `Promise.all([caches.has("nb-test"), indexedDB.databases()]).then(([cache, all]) => ({
      key: localStorage.getItem("nb-key"), storage: localStorage.getItem("nb-test") !== null,
      cookie: document.cookie.includes("nb-test"), cache, database: all.some((one) => one.name === "nb-test") }))`);
  await pair();
  await inPage(COMPUTER, `localStorage.setItem("nb-test", "1"); document.cookie = "nb-test=1; path=/; max-age=600";
    Promise.all([caches.open("nb-test"), new Promise((done) => (indexedDB.open("nb-test").onsuccess = (opened) => done(opened.target.result.close())))])
      .then(() => true)`);
  const before = await kept();
  assert(before.key && before.storage && before.cookie && before.cache && before.database, JSON.stringify(before));

  shell(`am start -W -a ${APP}.COMPUTERS -n ${APP}/.MainActivity`);
  await tap(/^remove\s*$/i);
  await sleep(2000);
  shell(`am start -W -a android.intent.action.VIEW -d 'nbcode://connect?url=${COMPUTER}/' ${APP}`);
  await tap(/^connect\s*$/i);
  await find(/Allow this device|Let this browser/, 60);
  const { key, ...others } = await kept();
  assert.notEqual(key, before.key, "the key is gone");
  assert.deepEqual(others, { storage: false, cookie: false, cache: false, database: false });
  console.log("ok   a removed computer leaves nothing behind and has to let the device in again");
}

/** A file chooser hides the app as leaving it does. After a while the lock has to ask again. */
async function locked() {
  const asks = /NB Code is locked|Open NB Code/;
  const choose = async () => {
    await inPage(COMPUTER, `{ const field = document.createElement("input"); field.type = "file"; field.accept = ".txt"; field.click(); }`);
    await sleep(3000);
  };
  const enter = async (question) => {
    await find(question, 20);
    await sleep(1000);
    shell("input text 1234; input keyevent ENTER");
    await sleep(2000);
  };
  await pair();
  shell("locksettings set-pin 1234");
  try {
    shell(`am start -W -a ${APP}.COMPUTERS -n ${APP}/.MainActivity`);
    await tap("Lock with fingerprint");
    await enter("Lock NB Code");
    await tap(/^done\s*$/i);
    await choose();
    shell("input keyevent BACK");
    await find(BOX, 20);
    assert.equal(look(asks), undefined, "picking a file takes a moment, and is not leaving");
    await choose();
    shell("input keyevent HOME");
    await sleep(35_000);
    launch();
    await sleep(3000);
    // The chooser may still be on top. Back out of it until NB Code is in front, locked or not.
    for (let tries = 0; tries < 4 && !look(asks) && !look(BOX); tries++, await sleep(2000)) shell("input keyevent BACK");
    await find(asks, 10);
    console.log("ok   the lock asks again after a long while in a file chooser");
  } finally {
    shell("locksettings clear --old 1234");
  }
}

/** What can't be kept is said, and what came with it stays. */
async function sharing() {
  await pair();
  shell("dd if=/dev/zero of=/sdcard/Download/nb-big.bin bs=1048576 count=30; echo small > /sdcard/Download/nb-small.txt");
  const uri = (name) => `content://media/external/file/${shell(`content query --uri content://media/external/file --projection _id --where "_display_name='${name}'"`).match(/_id=(\d+)/)[1]}`;
  const toast = () => /Toast/.test(shell("dumpsys window windows"));
  const share = async (name) => {
    const file = uri(name);
    // What was said about the share before may still be on the screen.
    for (let tries = 0; tries < 40 && toast(); tries++) await sleep(500);
    shell(`am start -a android.intent.action.SEND -d ${file} -t application/octet-stream --grant-read-uri-permission --eu android.intent.extra.STREAM ${file} --es android.intent.extra.TEXT "'caption of ${name}'" -n ${APP}/.ShareActivity`);
    let said = false;
    for (let tries = 0; tries < 10; tries++, await sleep(300)) said ||= toast();
    return said;
  };
  const kept = () => shell(`run-as ${APP} sh -c 'find files/shared -type f; cat files/shared/*/*.nbtext; true'`);
  assert.equal(await share("nb-big.bin"), true, "a file that is too big is said to be");
  assert.match(kept(), /caption of nb-big\.bin/, "what was written with it stays");
  assert.doesNotMatch(kept(), /nb-big\.bin\n|\.part/);
  assert.equal(await share("nb-small.txt"), false);
  assert.match(kept(), /nb-small\.txt\n/);
  assert.match(kept(), /caption of nb-small\.txt/);
  console.log("ok   a share that loses a file says so and keeps the rest");
}

/** Day and night change the colours, and must not load the page again. */
async function nightfall() {
  shell("cmd uimode night no");
  await pair();
  await inPage(COMPUTER, "window.__stays = 1");
  shell("cmd uimode night yes");
  await sleep(4000);
  const page = await inPage(COMPUTER, `[window.__stays ?? null, matchMedia("(prefers-color-scheme: dark)").matches]`);
  shell("cmd uimode night no");
  assert.deepEqual(page, [1, true], "the page turns dark without loading again");
  console.log("ok   at nightfall the page turns dark and stays where it was");
}

async function pictures() {
  await computer("net?mode=on");
  await pair();
  await computer("ask?id=picture");
  await find("Approve and continue");
  await shot("1-approval");
  await tap("See what changed");
  await find("map.ts");
  await shot("2-changes");
  const restart = async () => {
    stop();
    launch();
    await find(BOX, 90);
  };
  /** A narrow screen keeps the list of threads behind a button. */
  const threads = async () => {
    await find(BOX);
    if (look("Show sidebar")) await tap("Show sidebar");
  };
  await restart();
  await threads();
  await shot("3-projects");
  await tap("Elevation profile under the route");
  await find("in metres or in feet");
  await shot("4-question");
  await threads();
  await tap("Bread Timer");
  // The web view doesn't tell of rows that were unfolded just now. A page loaded anew does.
  await sleep(1500);
  await restart();
  await threads();
  await tap("Dark mode for the timer screen");
  await find("Contrast 12:1");
  await shot("5-thread");
}

adb("reverse", "tcp:7440", "tcp:7440");
adb("logcat", "-b", "crash", "-c");
if (only === "pictures") await pictures();
else {
  await demo();
  await approvals();
  await strangers();
  await senses();
  await removing();
  await locked();
  await sharing();
  await nightfall();
}
assert.doesNotMatch(adb("logcat", "-d", "-b", "crash").toString(), /nbcode/, "the app never crashed");
console.log("all passed");
