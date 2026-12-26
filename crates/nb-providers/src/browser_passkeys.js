// Runs before a page's own scripts. When the page asks for a passkey, NB Code asks the owner first: a browser
// without a window can't show the system's prompt, and the page would wait for good.
(windowless) => {
  const send = globalThis.nbPasskey;
  delete globalThis.nbPasskey;
  if (!send || !globalThis.PublicKeyCredential) return;

  const text = (bytes) => {
    const all = ArrayBuffer.isView(bytes) ? new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength) : new Uint8Array(bytes);
    return btoa(Array.from(all, (byte) => String.fromCharCode(byte)).join('')).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  };
  const bytes = (text) => Uint8Array.from(atob(text.replace(/-/g, '+').replace(/_/g, '/')), (letter) => letter.charCodeAt(0)).buffer;
  const known = (list) => (list ?? []).map(({ id, type, transports }) => ({ id: text(id), type, transports }));
  const tell = (id, kind, about) => send(JSON.stringify({ id, kind, ...about }));
  const refused = () => new DOMException('The operation either timed out or was not allowed.', 'NotAllowedError');

  const ask = (kind, about, signal) =>
    new Promise((answered, stopped) => {
      signal?.throwIfAborted();
      const id = crypto.randomUUID();
      document.addEventListener(id, ({ detail }) => answered({ ...detail, id }), { once: true });
      signal?.addEventListener('abort', () => (tell(id, 'stop'), stopped(signal.reason)), { once: true });
      tell(id, kind, about);
    });

  // What NB Code or another window of the same site signed, as this page expects it.
  const signed = (json) => {
    const like = (kind, fields) => {
      const described = Object.entries(fields).map(([name, value]) => [name, { value, enumerable: true }]);
      return Object.create(kind.prototype, Object.fromEntries(described));
    };
    const { clientDataJSON, authenticatorData, signature, userHandle } = json.response;
    return like(PublicKeyCredential, {
      id: json.id,
      rawId: bytes(json.rawId),
      type: json.type,
      authenticatorAttachment: json.authenticatorAttachment ?? null,
      response: like(AuthenticatorAssertionResponse, {
        clientDataJSON: bytes(clientDataJSON),
        authenticatorData: bytes(authenticatorData),
        signature: bytes(signature),
        userHandle: userHandle ? bytes(userHandle) : null
      }),
      getClientExtensionResults: () => json.clientExtensionResults ?? {},
      toJSON: () => json
    });
  };

  const uses = {
    async get(call, options) {
      const { publicKey, mediation, signal } = options;
      const { rpId, challenge, timeout, userVerification, allowCredentials } = publicKey;
      const wanted = { rpId, challenge: text(challenge), timeout, userVerification, allowCredentials: known(allowCredentials) };
      const answer = await ask('get', { site: rpId, conditional: mediation === 'conditional', wanted }, signal);
      if (answer.signed) return signed(answer.signed);
      if (answer.refused) throw refused();
      return call(options);
    },
    async create(call, options) {
      const { publicKey, mediation, signal } = options;
      const about = { site: publicKey.rp?.id, account: publicKey.user?.name, conditional: mediation === 'conditional' };
      const answer = await ask('create', { ...about, exclude: known(publicKey.excludeCredentials) }, signal);
      if (answer.exists) throw new DOMException('A passkey for this account is already saved.', 'InvalidStateError');
      if (answer.refused) throw refused();
      if (!answer.ready) return call(options);
      const authenticatorSelection = { ...publicKey.authenticatorSelection, authenticatorAttachment: undefined };
      try {
        const made = await call({ publicKey: { ...publicKey, authenticatorSelection }, signal });
        tell(answer.id, 'done', { ok: true });
        return made;
      } catch (problem) {
        tell(answer.id, 'done', { ok: false });
        throw problem;
      }
    }
  };
  for (const [name, use] of Object.entries(uses)) {
    CredentialsContainer.prototype[name] = new Proxy(CredentialsContainer.prototype[name], {
      apply: (real, self, given) => {
        const call = (options) => Reflect.apply(real, self, [options]);
        return given[0]?.publicKey ? use(call, given[0]) : Reflect.apply(real, self, given);
      }
    });
  }
  // Pages hide their passkey button where these say no, as they do without a window.
  if (windowless) {
    for (const name of ['isUserVerifyingPlatformAuthenticatorAvailable', 'isConditionalMediationAvailable']) {
      PublicKeyCredential[name] = new Proxy(PublicKeyCredential[name] ?? (() => {}), { apply: () => Promise.resolve(true) });
    }
  }
}
