import { createHmac, generateKeyPairSync, sign } from "node:crypto";
import { createServer } from "node:http";

function b64url(input) {
  const buf = typeof input === "string" ? Buffer.from(input, "utf8") : Buffer.from(input);
  return buf.toString("base64url");
}

function encodePart(obj) {
  return b64url(JSON.stringify(obj));
}

export async function startTestIssuer() {
  const rsa = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const ec = generateKeyPairSync("ec", { namedCurve: "P-256" });
  const rsaExtra = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const strangerRsa = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const strangerEc = generateKeyPairSync("ec", { namedCurve: "P-256" });

  const rsaPubJwk = {
    ...rsa.publicKey.export({ format: "jwk" }),
    kid: "rsa-1",
    use: "sig",
    alg: "RS256",
  };
  const ecPubJwk = {
    ...ec.publicKey.export({ format: "jwk" }),
    kid: "ec-1",
    use: "sig",
    alg: "ES256",
  };
  const rsaExtraPubJwk = {
    ...rsaExtra.publicKey.export({ format: "jwk" }),
    kid: "rsa-2",
    use: "sig",
    alg: "RS256",
  };

  let activeKeys = [rsaPubJwk, ecPubJwk];
  let jwksRequests = 0;
  let down = false;
  let discoveryRequests = 0;

  let issuerUrl = "";
  const server = createServer((req, res) => {
    if (req.url === "/.well-known/openid-configuration") {
      discoveryRequests++;
      res.writeHead(200, { "content-type": "application/json" });
      res.end(
        JSON.stringify({
          issuer: issuerUrl,
          jwks_uri: `${issuerUrl}/jwks`,
        }),
      );
      return;
    }
    if (req.url === "/jwks") {
      jwksRequests++;
      if (down) return res.writeHead(503).end();
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ keys: activeKeys }));
      return;
    }
    res.writeHead(404);
    res.end();
  });

  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  issuerUrl = `http://127.0.0.1:${port}`;
  const jwksUri = `${issuerUrl}/jwks`;

  function signJwt(payloadOverrides = {}, opts = {}) {
    const nowSec = Math.floor(Date.now() / 1000);
    const alg = opts.alg ?? "RS256";
    const keyChoice = opts.key ?? (alg === "ES256" ? "ec" : "rsa");
    const kid =
      "kid" in opts
        ? opts.kid
        : keyChoice === "ec"
          ? "ec-1"
          : keyChoice === "rsa-2"
            ? "rsa-2"
            : "rsa-1";

    const header = { typ: "JWT", alg, ...(kid !== undefined ? { kid } : {}), ...(opts.header ?? {}) };
    const payload = {
      iss: issuerUrl,
      sub: "user-a",
      aud: "test-client",
      iat: nowSec,
      exp: nowSec + 300,
      ...payloadOverrides,
    };

    const headPart = encodePart(header);
    const bodyPart = encodePart(payload);
    const signingInput = `${headPart}.${bodyPart}`;

    if (alg === "none") {
      return `${signingInput}.${opts.sig ?? ""}`;
    }

    if (alg === "HS256") {
      const secret =
        opts.hmacSecret ?? rsa.publicKey.export({ type: "spki", format: "pem" });
      const mac = createHmac("sha256", secret).update(signingInput).digest();
      return `${signingInput}.${b64url(mac)}`;
    }

    let privateKey;
    if (keyChoice === "rsa") privateKey = rsa.privateKey;
    else if (keyChoice === "rsa-2") privateKey = rsaExtra.privateKey;
    else if (keyChoice === "ec") privateKey = ec.privateKey;
    else if (keyChoice === "stranger-rsa") privateKey = strangerRsa.privateKey;
    else if (keyChoice === "stranger-ec") privateKey = strangerEc.privateKey;
    else throw new Error(`unknown keyChoice ${keyChoice}`);

    let sigBuf;
    if (alg === "RS256") {
      sigBuf = sign("sha256", Buffer.from(signingInput), privateKey);
    } else if (alg === "ES256") {
      sigBuf = sign("sha256", Buffer.from(signingInput), {
        key: privateKey,
        dsaEncoding: "ieee-p1363",
      });
    } else {
      throw new Error(`unsupported test alg ${alg}`);
    }

    return `${signingInput}.${b64url(sigBuf)}`;
  }

  return {
    issuerUrl,
    jwksUri,
    rsaPubPem: rsa.publicKey.export({ type: "spki", format: "pem" }),
    ecPubPem: ec.publicKey.export({ type: "spki", format: "pem" }),
    rsaPubJwk,
    ecPubJwk,
    signJwt,
    publishSecondRsaKey() {
      activeKeys = [rsaPubJwk, ecPubJwk, rsaExtraPubJwk];
    },
    set down(now) {
      down = now;
    },
    get jwksRequests() {
      return jwksRequests;
    },
    get discoveryRequests() {
      return discoveryRequests;
    },
    async close() {
      server.closeAllConnections?.();
      await new Promise((resolve) => server.close(resolve));
    },
  };
}
