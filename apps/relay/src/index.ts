import { accountObjectName, KeysUnavailable, verifyIdToken } from "./auth";
import type { Env } from "./env";
import {
  AccountRelay,
  CLOSE_BAD_MESSAGE,
  CLOSE_ORIGIN,
  CLOSE_TOKEN,
  CLOSE_TOO_MANY,
  CLOSE_TRY_LATER,
  SUBPROTOCOL,
} from "./relay";

export { AccountRelay };

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url);

    if (url.pathname === "/health" && request.method === "GET") {
      return new Response("ok\n", {
        status: 200,
        headers: { "content-type": "text/plain; charset=utf-8" },
      });
    }

    let role: "host" | "guest";
    if (url.pathname === "/v1/host") {
      role = "host";
    } else if (url.pathname === "/v1/guest") {
      role = "guest";
    } else {
      return new Response("Not Found", { status: 404 });
    }

    if (request.method !== "GET") {
      return new Response("Method Not Allowed", { status: 405 });
    }

    const upgrade = request.headers.get("upgrade");
    if (!upgrade || upgrade.toLowerCase() !== "websocket") {
      return new Response("Upgrade Required", { status: 426 });
    }

    const protocols = parseSubprotocols(request.headers.get("sec-websocket-protocol"));
    const offeredMainProtocol = protocols.includes(SUBPROTOCOL);

    // Check Origin before token verification and before touching any Durable Object.
    const origin = request.headers.get("origin");
    if (role === "host") {
      if (origin !== null) {
        return rejectWebSocket(CLOSE_ORIGIN, "origin", offeredMainProtocol);
      }
    } else if (origin !== null) {
      const allowedOrigins = parseAllowedOrigins(env.ALLOWED_ORIGINS);
      if (!allowedOrigins.has(origin)) {
        return rejectWebSocket(CLOSE_ORIGIN, "origin", offeredMainProtocol);
      }
    }

    if (!offeredMainProtocol) {
      return rejectWebSocket(CLOSE_BAD_MESSAGE, "protocol", false);
    }

    const token = extractToken(protocols);
    if (!token) {
      return rejectWebSocket(CLOSE_TOKEN, "token", true);
    }

    let account;
    try {
      account = await verifyIdToken(token, {
        issuer: env.OIDC_ISSUER,
        jwksUri: env.OIDC_JWKS_URI,
        clientId: env.OIDC_CLIENT_ID,
      });
    } catch (error) {
      // Refusing the token would make every device ask for a new sign-in because of a hiccup.
      if (error instanceof KeysUnavailable) return rejectWebSocket(CLOSE_TRY_LATER, "try later", true);
      throw error;
    }
    if (!account) {
      return rejectWebSocket(CLOSE_TOKEN, "token", true);
    }

    const name = await accountObjectName(account.iss, account.sub);
    const id = env.ACCOUNT_RELAY.idFromName(name);
    const stub = env.ACCOUNT_RELAY.get(id);

    // Never forward the raw ID token or client headers into the Durable Object.
    const forward = new Request(`https://relay.internal/v1/${role}`, {
      method: "GET",
      headers: {
        Upgrade: "websocket",
        "X-Relay-Role": role,
        "X-Relay-Exp": String(account.expMs),
      },
    });
    const response = await stub.fetch(forward);
    if (response.status === 429) {
      return rejectWebSocket(CLOSE_TOO_MANY, "too many", true);
    }
    if (response.status === 401) {
      return rejectWebSocket(CLOSE_TOKEN, "token", true);
    }
    return response;
  },
} satisfies ExportedHandler<Env>;

function parseSubprotocols(header: string | null): string[] {
  if (!header) return [];
  return header
    .split(",")
    .map((part) => part.trim())
    .filter((part) => part.length > 0);
}

function extractToken(protocols: string[]): string | null {
  let token: string | null = null;
  for (const proto of protocols) {
    if (proto.startsWith("token.")) {
      if (token !== null) return null;
      const value = proto.slice("token.".length);
      if (value.length === 0) return null;
      token = value;
    }
  }
  return token;
}

function parseAllowedOrigins(raw: string | undefined): Set<string> {
  const set = new Set<string>();
  if (!raw) return set;
  for (const entry of raw.split(",")) {
    const trimmed = entry.trim();
    if (trimmed.length > 0) {
      set.add(trimmed);
    }
  }
  return set;
}

// Reject in the Worker without invoking the Durable Object while still returning a readable close code.
function rejectWebSocket(code: number, reason: string, echoProtocol: boolean): Response {
  const pair = new WebSocketPair();
  const [client, server] = Object.values(pair);
  server.accept();
  server.close(code, reason);
  const headers = new Headers();
  if (echoProtocol) {
    headers.set("Sec-WebSocket-Protocol", SUBPROTOCOL);
  }
  return new Response(null, {
    status: 101,
    webSocket: client,
    headers,
  });
}
