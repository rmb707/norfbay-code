/** Plays a sign-in service, a company's or NorfBay's, which speaks OpenID Connect, and a company's log system. */
import { createHash, generateKeyPairSync, randomUUID, sign } from "node:crypto";
import { createServer } from "node:http";

export const CLIENT = "nb-code-desktop";
export const LOG_TOKEN = "stand-in-log-token";

/** `website` is an origin whose pages may ask for tokens themselves. */
export async function startIdentity(port, { client = CLIENT, website = "" } = {}) {
  const url = `http://localhost:${port}`;
  const { publicKey, privateKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const codes = new Map(), entries = [];
  const part = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
  const it = {
    url, entries,
    /** Who is at the keyboard of the service's page. */
    person: { sub: "u1", email: "sam@acme.internal", email_verified: true, name: "Sam Rivera", groups: ["Engineering"] },
    /** Nobody may work there any more. */
    closed: false,
    /** How many seconds a statement is good for. */
    lasts: 300,
    logRefuses: false,
    asked: 0,
    close: () => new Promise((resolve) => { server.close(resolve); server.closeAllConnections(); }),
  };
  const statement = (nonce) => {
    const now = Math.floor(Date.now() / 1000);
    const covered = `${part({ alg: "RS256", kid: "k1" })}.${part({ iss: url, aud: client, iat: now, exp: now + it.lasts, nonce, ...it.person })}`;
    return `${covered}.${sign("sha256", Buffer.from(covered), privateKey).toString("base64url")}`;
  };
  const server = createServer(async (req, res) => {
    let body = "";
    for await (const piece of req) body += piece;
    const { pathname, searchParams: query } = new URL(req.url, url);
    const say = (status, value) => { res.writeHead(status, { "content-type": "application/json", ...(website && { "access-control-allow-origin": website }) }); res.end(JSON.stringify(value)); };
    if (pathname === "/.well-known/openid-configuration") {
      return say(200, { issuer: url, authorization_endpoint: `${url}/authorize`, token_endpoint: `${url}/token`, jwks_uri: `${url}/keys`, scopes_supported: ["openid", "email", "profile", "offline_access", "groups"] });
    }
    if (pathname === "/keys") return say(200, { keys: [{ ...publicKey.export({ format: "jwk" }), kid: "k1", use: "sig" }] });
    if (pathname === "/authorize") {
      const code = randomUUID();
      codes.set(code, Object.fromEntries(query));
      const back = new URL(query.get("redirect_uri"));
      back.searchParams.set("code", code);
      back.searchParams.set("state", query.get("state"));
      res.writeHead(302, { location: String(back) });
      return res.end();
    }
    if (pathname === "/token") {
      const form = new URLSearchParams(body);
      if (it.closed || form.get("client_id") !== client) return say(400, { error: "invalid_grant", error_description: "This account was closed." });
      if (form.get("grant_type") === "refresh_token") {
        it.asked++;
        return form.get("refresh_token") === "again" ? say(200, { access_token: "x", id_token: statement() }) : say(400, { error: "invalid_grant" });
      }
      const asked = codes.get(form.get("code"));
      codes.delete(form.get("code"));
      const proven = asked && createHash("sha256").update(form.get("code_verifier") ?? "").digest("base64url") === asked.code_challenge;
      if (!proven || form.get("redirect_uri") !== asked.redirect_uri) return say(400, { error: "invalid_grant", error_description: "That code isn't good." });
      return say(200, { access_token: "x", refresh_token: "again", id_token: statement(asked.nonce) });
    }
    if (pathname === "/log") {
      if (it.logRefuses || req.headers.authorization !== `Bearer ${LOG_TOKEN}`) return say(503, {});
      entries.push(...JSON.parse(body).entries);
      return say(200, {});
    }
    say(404, {});
  });
  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  return it;
}
