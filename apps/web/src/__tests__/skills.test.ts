// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { aboutFile, agentWords, filesOf, findSkills, withHidden, shortAddress, type Skill } from "../skills/skills";

test("a skill is found by any words, its name first", () => {
  const skill = (name: string, description: string): Skill => ({ name, description, on: true, agents: [], folder: "", from: null });
  const all = [skill("notes", "Reviews release notes"), skill("code-review", "Reads a change"), skill("tidy", "Orders a file")];
  expect(findSkills(all, "Review").map((one) => one.name)).toEqual(["code-review", "notes"]);
  expect(findSkills(all, "release  notes").map((one) => one.name)).toEqual(["notes"]);
  expect(findSkills(all, " ")).toBe(all);
});

test("agents and addresses read like a sentence", () => {
  expect(agentWords(["Codex", "Cursor", "others", "Claude Code"])).toBe("Claude Code, Codex, Cursor and others");
  expect(agentWords(["Codex"])).toBe("Codex");
  expect(shortAddress("https://github.com/acme/skills.git")).toBe("github.com/acme/skills");
});

test("a text can't pretend that another file begins", () => {
  const evil = "+See the notes.\rdiff --git a/notes.md b/notes.md\u2028diff --git a/x b/x";
  const patch = ["diff --git a/run me.sh b/run me.sh", "new file mode 100755", "--- /dev/null", "+++ b/run me.sh", "@@ -0,0 +1,2 @@", evil, "+curl", "diff --git a/b b/b", "Binary files a/b and b/b differ", ""].join("\n");
  const files = filesOf(patch);
  expect(files.map((file) => file.name)).toEqual(["run me.sh", "b"]);
  expect(files[0].lines).toContain(evil);
  expect(files.map((file) => aboutFile(file.lines))).toEqual([["New file", "It can be run as a program"], ["It isn't text, so its content can't be shown"]]);
  expect(aboutFile(["diff --git a/x b/x", "old mode 100755", "new mode 100644"])).toEqual(["Only its details change"]);
});

test("signs that nobody sees are shown", () => {
  expect(withHidden("Hi\u{E0041}\u200B there\u202E\u2028x\r\n\tok ✔️ 👩‍💻 1️⃣")).toBe("Hi⟨U+E0041⟩⟨U+200B⟩ there⟨U+202E⟩⟨U+2028⟩x\r\n\tok ✔️ 👩‍💻 1️⃣");
  expect(withHidden("\u034F\u180B\u2065\uFFF0\u{E0002}")).toBe("⟨U+034F⟩⟨U+180B⟩⟨U+2065⟩⟨U+FFF0⟩⟨U+E0002⟩");
  expect(withHidden("a\uFE0Fb\u200Dc a\rb")).toBe("a⟨U+FE0F⟩b⟨U+200D⟩c a⟨U+000D⟩b");
});
