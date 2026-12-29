// @ts-expect-error Bun provides this module only when running tests.
import { expect, test } from "bun:test";
import { matchingPasswords, passwordHost } from "../browser/passwordSelection";

const select = (text: string) => matchingPasswords(new File([text], "sample.csv"), "shop.example");

test("Google Password Manager selection keeps a quoted password and isolates the exact host", async () => {
  const matches = await select('name,url,username,password,note\nShop,https://shop.example/login,ada," a,b""c ",\nOther,https://elsewhere.example/b,bob,other,\n');
  expect([...matches]).toEqual([["ada", ' a,b"c ']]);
});
test("Apple Passwords selection accepts a BOM and preserves newlines", async () => {
  expect([...await select('\uFEFFTitle,URL,Username,Password,Notes,OTPAuth\r\nShop,https://SHOP.example/,ada,"a\nb",,\r\n')]).toEqual([["ada", "a\nb"]]);
});
test("no unapproved sites, ports or insecure protocols", async () => {
  for (const input of ["https://name@shop.example", "localhost", "https://127.0.0.1", "file:///folder"]) expect(passwordHost(input)).toBe("");
  for (const url of ["http://shop.example", "https://shop.example.evil", "https://shop.example:8443", "https://accounts.shop.example"]) {
    expect((await select("url,username,password\n" + url + ",ada,sample")).size).toBe(0);
  }
});
test("ambiguous credentials and malformed files never disclose rows", async () => {
  await expect(select("url,username,password\nshop.example,ada,a\nshop.example,ada,b")).rejects.toThrow("different passwords");
  await expect(select('url,username,password\nshop.example,ada,"oops')).rejects.toThrow(/^This file could not be read as a password CSV\.$/);
});
