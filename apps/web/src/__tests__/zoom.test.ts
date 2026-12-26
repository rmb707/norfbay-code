// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { fitting, stepped } from "../files/zoom";

test("a step goes to the next tenth, also from a size in between", () => {
  expect([stepped(1, 1), stepped(1, -1)]).toEqual([1.1, 0.9]);
  expect([stepped(1.17, 1), stepped(1.17, -1)]).toEqual([1.2, 1.1]);
  let zoom = 0.6;
  for (let i = 0; i < 24; i++) zoom = stepped(zoom, 1);
  expect(zoom).toBe(3);
  for (let i = 0; i < 24; i++) zoom = stepped(zoom, -1);
  expect(zoom).toBe(0.6);
});

test("all of a picture is in view, and a small one doesn't turn into blur", () => {
  const room = { width: 1200, height: 800 };
  expect(fitting({ width: 2400, height: 800 }, room, false)).toBe(0.5);
  expect(fitting({ width: 800, height: 3200 }, room, false)).toBe(0.25);
  expect(fitting({ width: 20, height: 20 }, room, false)).toBe(2);
  // A drawing stays sharp at any size.
  expect(fitting({ width: 20, height: 20 }, room, true)).toBe(40);
});
