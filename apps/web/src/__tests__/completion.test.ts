// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { completion } from "../browser/completion";

const place = (url: string, visits = 1) => ({ url, title: "", visits, last_visit: null, bookmarked: false });

test("an address is completed to its site, and then to one of its pages", () => {
  const places = [place("https://www.shop.example/lamps/7"), place("http://127.0.0.1:3000/")];
  expect(completion("sh", places)).toEqual({ rest: "op.example", url: "https://www.shop.example" });
  expect(completion("SHOP.example/", places)).toEqual({ rest: "lamps/7", url: "https://www.shop.example/lamps/7" });
  expect(completion("127", places)).toEqual({ rest: ".0.0.1:3000", url: "http://127.0.0.1:3000" });
});

test("nothing is filled in for words, for all of an address, or for a page nobody opened", () => {
  const places = [place("https://shop.example/lamps", 0)];
  for (const typed of ["", "shop lamps", "lamps", "shop.example", "shop.example/l"]) expect(completion(typed, places)).toBeNull();
});
