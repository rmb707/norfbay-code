// Local runner for the relay Worker using esbuild + Miniflare (workerd) with isolated local state.
//   node apps/relay/local.mjs [port]
// Environment:
//   PORT                                 port to listen on (or pass as first argument; 0 picks a free port)
//   OIDC_ISSUER (or NB_LINK_ISSUER)      expected token issuer
//   OIDC_JWKS_URI                        keys endpoint URL (defaults to discovery when issuer is overridden)
//   OIDC_CLIENT_ID                       expected audience / client id
//   ALLOWED_ORIGINS (or ALLOWED_ORIGIN)  comma-separated allowed browser origins for /v1/guest
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { Log, LogLevel, Miniflare } from "miniflare";

const HERE = dirname(fileURLToPath(import.meta.url));

function readWranglerDefaults() {
  const raw = readFileSync(join(HERE, "wrangler.jsonc"), "utf8");
  const withoutComments = raw.replace(/^\s*\/\/.*$/gm, "");
  const parsed = JSON.parse(withoutComments);
  return {
    compatibilityDate: parsed.compatibility_date ?? "2026-12-01",
    vars: parsed.vars ?? {},
  };
}

let cachedBundle = null;
async function bundleWorker() {
  if (cachedBundle) return cachedBundle;
  const result = await build({
    entryPoints: [resolve(HERE, "src/index.ts")],
    bundle: true,
    format: "esm",
    target: "es2022",
    platform: "neutral",
    conditions: ["workerd", "worker", "browser"],
    mainFields: ["module", "main"],
    external: ["cloudflare:workers"],
    write: false,
  });
  cachedBundle = result.outputFiles[0].text;
  return cachedBundle;
}

export async function startLocalRelay(options = {}) {
  const defaults = readWranglerDefaults();
  const envIssuer = options.issuer ?? process.env.OIDC_ISSUER ?? process.env.NB_LINK_ISSUER;
  const issuer = envIssuer ?? defaults.vars.OIDC_ISSUER;
  const jwksUri =
    options.jwksUri ??
    process.env.OIDC_JWKS_URI ??
    (envIssuer ? "" : defaults.vars.OIDC_JWKS_URI ?? "");
  const clientId = options.clientId ?? process.env.OIDC_CLIENT_ID ?? defaults.vars.OIDC_CLIENT_ID;
  const allowedOrigins =
    options.allowedOrigins ??
    process.env.ALLOWED_ORIGINS ??
    process.env.ALLOWED_ORIGIN ??
    defaults.vars.ALLOWED_ORIGINS ??
    "";
  const requestedPort =
    options.port !== undefined
      ? Number(options.port)
      : process.env.PORT !== undefined
        ? Number(process.env.PORT)
        : 8787;

  const contents = await bundleWorker();
  const persistDir = mkdtempSync(join(tmpdir(), "nb-link-relay-"));

  const mf = new Miniflare({
    host: "127.0.0.1",
    port: requestedPort,
    log: new Log(LogLevel.NONE),
    logRequests: false,
    enableDevRegistry: false,
    resourcePersistencePath: persistDir,
    workers: [
      {
        config: {
          name: "nb-link-relay",
          compatibilityDate: defaults.compatibilityDate,
          manifest: {
            mainModule: "index.mjs",
            modules: {
              "index.mjs": { type: "esm", contents },
            },
          },
          exports: {
            AccountRelay: { type: "durable-object", storage: "sqlite" },
          },
          env: {
            ACCOUNT_RELAY: {
              type: "durable-object",
              worker: "nb-link-relay",
              exportName: "AccountRelay",
            },
            OIDC_ISSUER: { type: "text", value: issuer },
            OIDC_JWKS_URI: { type: "text", value: jwksUri },
            OIDC_CLIENT_ID: { type: "text", value: clientId },
            ALLOWED_ORIGINS: { type: "text", value: allowedOrigins },
          },
        },
      },
    ],
  });

  try {
    const httpUrl = await mf.ready;
    const port = Number(httpUrl.port);
    const wsUrl = `ws://127.0.0.1:${port}`;
    const close = async () => {
      await mf.dispose();
      rmSync(persistDir, { recursive: true, force: true, maxRetries: 3 });
    };
    return {
      port,
      httpUrl: httpUrl.origin,
      wsUrl,
      mf,
      close,
    };
  } catch (error) {
    await mf.dispose().catch(() => {});
    rmSync(persistDir, { recursive: true, force: true, maxRetries: 3 });
    throw error;
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const portArg = process.argv[2] !== undefined ? Number(process.argv[2]) : undefined;
  const relay = await startLocalRelay(portArg !== undefined ? { port: portArg } : {});
  process.stdout.write(`${relay.wsUrl}\n`);
  let stopping = false;
  const stop = async () => {
    if (stopping) return;
    stopping = true;
    await relay.close();
    process.exit(0);
  };
  process.on("SIGINT", stop);
  process.on("SIGTERM", stop);
}
