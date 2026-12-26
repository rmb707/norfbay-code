// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { extractQuestionsFromMessage } from "../composer/questions";

test("an answer that an agent suggests points to no file of this computer", () => {
  const suggested = ["Use the scan (/srv/x/Documents/tax.pdf)", "Look at file:///srv/x/Desktop/shot.png", "Look at (C:\\Users\\x\\tax.pdf)", "Look at file:///C:/x.png", "Use the page (the new one)"];
  const [{ options }] = extractQuestionsFromMessage(`1. **Which one should I use?**\n${suggested.map((it) => `   - ${it}\n`).join("")}`);
  expect(options).toEqual(["Use the scan ( /srv/x/Documents/tax.pdf)", "Look at file: ///srv/x/Desktop/shot.png", "Look at ( C:\\Users\\x\\tax.pdf)", "Look at file: ///C:/x.png", "Use the page (the new one)"]);
  for (const option of options) expect(option).not.toMatch(/(\([<`]?|file:\/\/\/?)(\/|[A-Za-z]:[\\/])/);
});
