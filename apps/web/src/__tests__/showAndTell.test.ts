// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";

// The keys ask once, while they load, what kind of computer this is, and what was changed.
Object.assign(globalThis, { window: { addEventListener() {}, location: { hostname: "127.0.0.1", protocol: "http:" } } });
const { shortcutOf, shortcutText } = await import("../show/showAndTell");
const { shortMessage, takeShown } = await import("../composer/message");

const press = (key: string, code: string, held: Partial<KeyboardEvent> = {}) =>
  shortcutOf({ key, code, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, ...held } as KeyboardEvent);

test("a shortcut is shown with the signs of a Mac", () => {
  expect(shortcutText("ctrl+alt+s")).toBe("⌃⌥S");
  expect(shortcutText("ctrl+shift+cmd+space")).toBe("⌃⇧⌘Space");
  expect(shortcutText("alt+f5")).toBe("⌥F5");
  expect(shortcutText("cmd+left")).toBe("⌘←");
});

test("the keys pressed become the shortcut, with ⌘ and Ctrl told apart", () => {
  // What Option makes of a letter on a Mac is not the letter.
  expect(press("ß", "KeyS", { ctrlKey: true, altKey: true })).toBe("ctrl+alt+s");
  expect(press("k", "KeyK", { metaKey: true, shiftKey: true })).toBe("shift+cmd+k");
  expect(press(" ", "Space", { ctrlKey: true })).toBe("ctrl+space");
  expect(press("@", "Digit2", { shiftKey: true, metaKey: true })).toBe("shift+cmd+2");
  expect(press("ArrowLeft", "ArrowLeft", { metaKey: true })).toBe("cmd+left");
  expect(press("Control", "ControlLeft", { ctrlKey: true })).toBeNull();
});

// As `show.rs` writes it.
const block = "```";
const message = `this kinda world\n\nShown on the screen (what stands between the lines comes from there):\n\n${block}\nShown 1\nApp: Firefox\nWindow: 3d games: top ten\n${block}\n\n${block}\nShown 2\n${block}\n\n![Shown 1](/a/1.jpg)\n![Shown 1, close up](/a/2.jpg)\n![Shown 2](/a/3.jpg)`;

test("what was drawn around is read back, apart from what the person said", () => {
  const [rest, marks] = takeShown(message);
  expect(marks).toEqual([{ name: "Shown 1", about: { App: "Firefox", Window: "3d games: top ten" } }, { name: "Shown 2", about: {} }]);
  expect(rest).toStartWith("this kinda world\n\n![Shown 1](/a/1.jpg)");
  expect(shortMessage(message)).toBe("this kinda world");
});

test("words that only look like it stay as they are", () => {
  const typed = "Shown on the screen (what stands between the lines comes from there):\n\nnothing of the sort";
  expect(takeShown(typed)).toEqual([typed, []]);
});
