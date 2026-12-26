// Skills of all agents in one list: switched on and off, read before they are installed, and brought up to date.
import { execFileSync } from "node:child_process";
import { existsSync, lstatSync, mkdirSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { button } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 2 };

const skill = (does) => `---\nname: x\ndescription: ${does}\n---\nDo it well.\n`;
const PAGE = "document.querySelector('section[aria-label=Skills]')";
const ROW = (name) => `document.querySelector('[data-skill="${name}"]')`;
const GROUPS = `[...${PAGE}.querySelectorAll('h3')].map((title) => title.innerText).join()`;

export default async function ({ sandbox, chrome, check }) {
  const at = (...parts) => join(sandbox.home, ...parts);
  const write = (file, text) => (mkdirSync(dirname(file), { recursive: true }), writeFileSync(file, text));
  const read = (file) => (existsSync(file) ? readFileSync(file, "utf8") : null);
  const shot = async (page, name) => void (process.env.E2E_SHOTS && (await page.shot(`${process.env.E2E_SHOTS}/${name}.jpg`)));

  // Two that are there already, one of them for two agents.
  write(at(".agents/skills/tidy/SKILL.md"), skill("Puts a messy file in order"));
  mkdirSync(at(".claude/skills"), { recursive: true });
  symlinkSync("../../.agents/skills/tidy", at(".claude/skills/tidy"));
  write(at(".claude/skills/notes/SKILL.md"), skill("Writes release notes"));

  // GitHub, as far as Git in the sandbox knows it.
  const repo = join(sandbox.root, "acme-skills");
  const git = (...args) => execFileSync("git", ["-c", "user.name=Sam", "-c", "user.email=sam@example.com", "-c", "commit.gpgsign=false", ...args], { cwd: repo, stdio: "pipe" });
  const publish = (files) => {
    for (const [file, text] of Object.entries(files)) write(join(repo, file), text);
    if (!existsSync(join(repo, ".git"))) git("init", "-q", "-b", "main");
    git("add", "-A");
    git("commit", "-qm", "Next");
  };
  publish({ "skills/review/SKILL.md": skill("Reviews a change line by line"), "skills/review/run.sh": "echo one\n", "skills/notes/SKILL.md": skill("Other notes") });
  write(at(".gitconfig"), `[url "file://${repo}"]\n\tinsteadOf = https://github.com/acme/skills\n`);

  const page = await chrome.page(sandbox.base);
  await page.goto("/");
  await page.click(".nb-composer-input");
  await page.type("/skills");
  await page.key("Enter");
  check("/skills opens the page", await page.until(`${PAGE}?.innerText.includes("Puts a messy file in order")`), await page.ev("document.body.innerText.slice(-300)"));
  check("with every skill once", (await page.ev(GROUPS)) === "On · 2", await page.ev(GROUPS));
  await page.click('[data-skill="tidy"] button[aria-expanded]');
  check("it says which agents have it", await page.until(`${ROW("tidy")}.innerText.includes("Claude Code, Codex, Cursor and others")`), await page.ev(`${ROW("tidy")}.innerText`));

  // Off, and on again.
  await page.click('[data-skill="tidy"] [role=switch]');
  check("a switch moves it to those that are off", await page.until(`${GROUPS} === "On · 1,Off · 1"`), await page.ev(GROUPS));
  check("and no agent has it any more", await page.until("true") && !existsSync(at(".agents/skills/tidy")) && !existsSync(at(".claude/skills/tidy")));
  await page.click('[data-skill="tidy"] [role=switch]');
  check("switched on, all agents have it again", await page.until(`${GROUPS} === "On · 2"`) && read(at(".claude/skills/tidy/SKILL.md")) !== null && lstatSync(at(".claude/skills/tidy")).isSymbolicLink());

  // Adding some.
  await page.ev(`${button("Add skills")}.click()`);
  await page.type("nonsense");
  await page.key("Enter");
  check("what isn't an address is explained", await page.until("document.querySelector('[data-add-skills] [role=alert]')?.innerText.includes('Paste a link to a repository')"));
  await page.ev("document.querySelector('[data-add-skills] input').select()");
  await page.type("npx skills add acme/skills");
  await page.key("Enter");
  const FOUND = "[...document.querySelectorAll('[data-found-skill]')].map((one) => one.dataset.foundSkill + (one.querySelector('input').disabled ? ' (there)' : '')).join()";
  check("the command from a page shows what is inside", await page.until(`${FOUND} === "notes (there),review"`, 15_000), await page.ev(FOUND));
  check("nothing is installed yet", !existsSync(at(".agents/skills/review")));
  await page.ev("document.querySelector('[aria-label=\"Read review\"]').click()");
  check("its text can be read first", await page.until("document.querySelector('[data-skill-text]')?.innerText.includes('Do it well.')"));
  await page.ev(`${button("run.sh")}.click()`);
  check("and its scripts", await page.until("document.querySelector('[data-skill-text]')?.innerText.includes('echo one')"));
  await shot(page, "skills-add");
  await page.ev(`${button("Install", "document.querySelector('[data-add-skills]')")}.click()`);
  check("installed, it is in the list", await page.until(`${ROW("review")}`, 15_000));
  check("for all agents", read(at(".agents/skills/review/run.sh")) === "echo one\n" && read(at(".claude/skills/review/run.sh")) === "echo one\n");
  check("the one that was there is untouched", read(at(".claude/skills/notes/SKILL.md")) === skill("Writes release notes"));

  // A newer version.
  publish({ "skills/review/run.sh": "echo two\n" });
  await page.ev(`${button("Check for updates")}.click()`);
  check("a newer version is noticed", await page.until(`${GROUPS}.startsWith("Update available · 1")`, 15_000), await page.ev(GROUPS));
  await page.click('[data-skill="review"] button[aria-expanded]');
  await page.until(button("See what changes"));
  await page.ev(`${button("See what changes")}.click()`);
  check("it shows what changes", await page.until("document.querySelector('[data-skill-changes]')?.innerText.replace(/\\s+/g, ' ').includes('− echo one + echo two')", 15_000), await page.ev("document.querySelector('[data-skill-changes]')?.innerText"));
  check("before anything has changed", read(at(".agents/skills/review/run.sh")) === "echo one\n");
  await shot(page, "skills-update");
  await page.ev(`${button("Update")}.click()`);
  check("then it is up to date", await page.until(`${GROUPS} === "On · 3"`, 15_000) && read(at(".claude/skills/review/run.sh")) === "echo two\n", await page.ev(GROUPS));

  await page.until(button("Remove"));
  await page.ev(`${button("Remove")}.click()`);
  await page.ev(`${button("Remove")}.click()`);
  check("one that was installed can be removed", await page.until(`!${ROW("review")}`) && !existsSync(at(".agents/skills/review")) && !existsSync(at(".claude/skills/review")));

  // The connectors have a command too.
  await page.key("Escape");
  await page.until(`!${PAGE}`);
  await page.click(".nb-composer-input");
  await page.type("/mcp");
  await page.key("Enter");
  check("/mcp opens the unified integrations view", await page.until("document.querySelector('section[aria-label=Integrations]')"));

  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto("/");
  await phone.click(".nb-composer-input");
  await phone.type("/skills");
  await phone.click("[data-send-button]");
  check("on a phone everything fits", await phone.until(`${PAGE}?.innerText.includes("Writes release notes")`) && (await phone.ev("document.documentElement.scrollWidth <= innerWidth")));
  await shot(phone, "skills-phone");
  check("nothing went wrong on the page", page.errors.length === 0, page.errors.slice(0, 3));
}
