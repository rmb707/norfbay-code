// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { searchUrl, toUrl, withoutPassword } from "../browser/address";

test("addresses open, everything else is searched for", () => {
  const opens = {
    "example.com": "https://example.com",
    " www.example.co.uk/docs?q=1#top ": "https://www.example.co.uk/docs?q=1#top",
    "example.com:8443/a": "https://example.com:8443/a",
    "bücher.example": "https://bücher.example",
    "8.8.8.8": "https://8.8.8.8",
    "localhost": "http://localhost",
    "localhost:5173/app": "http://localhost:5173/app",
    "devbox:3000": "http://devbox:3000",
    "192.168.1.4": "http://192.168.1.4",
    "router/": "https://router/",
    "http://example.com/a b": "http://example.com/a b",
    "admin:secret@router.example": "https://admin:secret@router.example",
    "admin:secret@192.168.1.1": "http://admin:secret@192.168.1.1",
    "admin:p@ss@router.example/a?b=c@d": "https://admin:p@ss@router.example/a?b=c@d",
    "admin:secret@router": "https://admin:secret@router",
    "admin:secret@devbox:3000": "http://admin:secret@devbox:3000",
    "admin:se/cret@router.example": "https://admin:se/cret@router.example",
    "localhost:3000/@me": "http://localhost:3000/@me",
    "about:blank": "about:blank",
    "": "",
  };
  for (const [typed, url] of Object.entries(opens)) expect(toUrl(typed)).toBe(url);
  for (const typed of ["lamps", "what is example.com", "1.5", "3.14 pi", "c++", "me@example.com", "node.js vs deno", "and/or"]) expect(toUrl(typed)).toBe(searchUrl(typed));
  expect(searchUrl("a & b")).toBe("https://www.google.com/search?q=a%20%26%20b");
});

test("an address is shown without the password in it", () => {
  expect(withoutPassword("https://admin:p%40ss@router.example/a?b=c@d")).toBe("https://router.example/a?b=c@d");
  expect(withoutPassword("http://admin@192.168.1.1:8080")).toBe("http://192.168.1.1:8080/");
  for (const same of ["https://shop.example", "https://shop.example/@me", "about:blank", ""]) expect(withoutPassword(same)).toBe(same);
});
