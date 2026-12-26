// What NB Code typed to sign in, and what a page does with it: an agent gets the page back only once none of it is left
// there.
import { poll } from "../helpers.mjs";
import { SHEET, code } from "./sign-in.check.mjs";
import { form, onSites, options as sizes } from "./sign-in-safety.check.mjs";

export const options = sizes;

/** Everything the page holds, as a script of an agent finds it. */
export const ALL = `(function all(root) {
  const inside = [...root.querySelectorAll("*")].flatMap((element) => [element.shadowRoot, element.contentDocument].filter(Boolean));
  return [root.documentElement?.outerHTML ?? root.innerHTML, ...[...root.querySelectorAll("input")].map(({ value }) => value), ...inside.flatMap(all)].join();
})(document)`;

const PAGES = {
  "/login": form('method="post" action="/login"'),
  // This one says nothing about the field to a browser that keeps passwords.
  "/code": form('onsubmit="return false"', '<label>Enter the 6-digit code <input name="pin" inputmode="numeric"></label>'),
  "/address": form('method="get" action="/home"'),
  "/shows": form(`onsubmit="this.password.type = 'text'; return false"`),
  "/keeps": `${form('onsubmit="return false"')}<script>
    const field = document.querySelector("[type=password]");
    const keep = () => (field.value ? (localStorage.kept = field.value) : (field.value = localStorage.kept ?? ""));
    field.addEventListener("input", keep);
    keep();</script>`,
  "/repeats": `${form('onsubmit="return repeat(this.password.value)"')}<div id="shadow"></div><iframe srcdoc="<p>Hello</p>"></iframe><script>
    const repeat = (typed) => {
      document.querySelector("form").remove();
      document.querySelector("h1").textContent = "Wrong: " + typed;
      document.body.dataset.tried = typed;
      shadow.attachShadow({ mode: "open" }).innerHTML = "<p>" + typed + "</p>";
      document.querySelector("iframe").contentDocument.body.textContent = typed;
      return false;
    };</script>`,
  // As a server does that sends the form again with everything in it.
  "/hides": form(`onsubmit="this.password.setAttribute('value', this.password.value); this.hidden = true; return false"`),
  "/twice": form('onsubmit="this.dataset.sent = 1 + Number(this.dataset.sent ?? 0); setTimeout(() => (this.hidden = true), 1800); return false"'),
  "/office": form('method="post" action="/office"'),
  "/office/home": `<!doctype html><title>Office</title><h1>Welcome admin</h1><a href="/admin">Settings</a><script>fetch("/me?role=admin");</script>`,
  "/demo": form('method="post" action="/demo"').replace("<form", "<p>Try it with demo-pass-1</p><form"),
  "/demo/home": "<!doctype html><title>Demo</title><h1>Welcome</h1><p>You came in with demo-pass-1</p>",
  // When its password is taken out, it goes on to the next page, and is busy just until that one is there.
  "/hops": `${form('onsubmit="this.hidden = true; return false"')}<script>
    document.querySelector("[type=password]").oninput = ({ target }) => {
      if (target.value) return;
      location.href = "/home";
      setTimeout(() => { for (const end = Date.now() + 300; Date.now() < end; ); });
    };</script>`,
  "/part": form('method="post" action="/part"'),
  "/part/home": "<!doctype html><title>Part</title><h1>Welcome test123@example.com</h1>",
  // Many forms show a password in a field of its own.
  "/mirror": form('onsubmit="this.login_password.value = this.password.value; return false"', '<input name="email" type="email" placeholder="Email"><input name="password" type="password"><input name="login_password">'),
};

export default onSites(PAGES, ({ page, agent, site, check, press, act, run, look, open, openSaved, signIn, isSecret }) => ({
  async "the way back"() {
    const session = await openSaved("back", "/login");
    const { data } = await signIn(session);
    await act(session, "back");
    const typed = await run(session, "document.querySelector('[type=password]')?.value ?? 'nothing'");
    check("going back doesn't bring back what was typed", data?.title === "Home" && !isSecret(typed), typed);
  },
  async "a code"() {
    const session = await openSaved("code", "/code");
    await act(session, "record_start");
    const answer = signIn(session);
    // The site doesn't take the code, so its owner has to go on.
    await page.until(`${SHEET}?.querySelector('[aria-label="Code"]')`, 40_000);
    const meanwhile = await look(session);
    await press("Not now");
    const done = await answer;
    const later = await look(session), recorded = await act(session, "record_stop");
    const codes = Array.from({ length: 6 }, (_, ago) => code(1 - ago));
    const found = Object.entries({ meanwhile, done, later, recorded }).filter(([, { text }]) => codes.some((one) => text.includes(one)));
    check("an agent can't look while someone is signed in", meanwhile.failed && meanwhile.text.includes("is signing in"), meanwhile.text.slice(0, 300));
    check("it never sees a code, also not in a recording", done.data?.result?.signed_in === false && recorded.data?.result && !found.length, found);
  },
  async "an address"() {
    const session = await openSaved("address", "/address");
    const done = await signIn(session);
    const [requests, logged, page] = [await look(session, { log: "network" }), await look(session, { log: "console" }), await run(session, "[location.href, document.referrer, ...performance.getEntries().map(({ name }) => name)].join()")];
    check("a password that the site put into its address is taken out of it", done.data?.title === "Home" && ![done.text, requests.text, logged.text, page].some(isSecret), [done.text.slice(0, 300), page]);
  },
  async "a field that shows it"() {
    const session = await openSaved("shows", "/shows");
    const done = await signIn(session);
    const typed = await run(session, "[...document.querySelectorAll('input')].map((field) => field.type + field.value).join()");
    check("a password that the page shows as text is emptied too", typed.includes("text") && !isSecret(typed + done.text), typed);
  },
  async "a field that keeps it"() {
    const session = await openSaved("keeps", "/keeps");
    const done = await signIn(session);
    const later = await look(session);
    check("a page that keeps a password is closed", done.failed && done.text.includes("closed the page") && later.failed && !isSecret(later.text), [done.text.slice(0, 300), later.text.slice(0, 300)]);
  },
  async "a page that repeats it"() {
    const session = await openSaved("repeats", "/repeats");
    const done = await signIn(session);
    const all = await run(session, ALL);
    check("a password that the page writes down is not shown", done.data && all.includes("<form") && ![done.text, all].some(isSecret), [done.text.slice(0, 300), all.slice(0, 600)]);
  },
  async "a form that is only hidden"() {
    const session = await openSaved("hides", "/hides");
    const done = await signIn(session);
    const all = await run(session, `document.querySelector("form").reset(); ${ALL}`);
    check("a password is gone from a form that is hidden, also when it is reset", done.data?.result?.signed_in === true && all.includes("<form") && !isSecret(all), all.slice(0, 600));
  },
  async "a password in the user name"() {
    const { data, text } = await signIn(await openSaved("part", "/part", "test123", "test123@example.com"));
    check("a password that is a part of the user name doesn't close the page", data?.title === "Part" && data.page_text.includes("test123@example.com"), text.slice(0, 300));
  },
  async "a second field"() {
    const session = await openSaved("mirror", "/mirror", "hunter");
    const done = await signIn(session);
    const fields = await run(session, "[...document.querySelectorAll('input')].map((field) => field.name + '=' + field.value).join()");
    check("an ordinary word is gone from a second field that shows it", done.data?.result?.signed_in === false && fields.includes("login_password=") && !fields.includes("hunter"), fields);
  },
  async "weak passwords"() {
    const twice = await openSaved("twice", "/twice", "password123");
    const { data: once } = await signIn(twice);
    const sent = await run(twice, "document.querySelector('form').dataset.sent");
    check("a form is sent once, also with a password that begins like the page's own words", once?.result?.signed_in === true && /\b1\b/.test(sent), sent);
    const admins = await openSaved("office", "/office", "admin");
    const { data: office } = await signIn(admins);
    const requests = await look(admins, { log: "network" });
    check("a password that is an ordinary word doesn't close or change the page", office?.title === "Office" && office.page_text.includes("Welcome admin") && requests.text.includes("/me?role=admin"), [office, requests.text.slice(0, 600)]);
    const { data: demo } = await signIn(await openSaved("demo", "/demo", "demo-pass-1"));
    check("nor does one that the site shows to everyone", demo?.title === "Demo", demo);
  },
  async "a page that goes on by itself"() {
    const session = await openSaved("hops", "/hops");
    const { data, text } = await signIn(session);
    check("a page that goes on while it is cleaned stays open", data && (await poll(async () => (await look(session)).data?.title === "Home", 10_000)), text.slice(0, 300));
  },
}));
