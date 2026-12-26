# NorfBay link

Reaches NB Code from a phone or another browser without Tailscale. Both sign in with the same NorfBay account, a small relay passes their messages on, and the messages are encrypted between the two devices. It is off until someone turns it on under **Settings → Phone and tablet**. NB Code on one computer needs no account, and Tailscale keeps working.

**Not open yet.** The relay doesn't run, so neither the app nor `code.norfbay.ai` offers the sign-in. The two switches for it are in the relay's [README](../apps/relay/README.md#deploy).

This file is the contract between the three parts: the relay (`apps/relay`), the computer (`crates/nb-daemon/src/link*.rs`) and the page (`apps/web/src/link`). Change it first, then the parts.

## Who can see what

- The relay sees which account is connected, from which address, the names of its computers, and when and how much is sent. It stores none of that and never logs it. It can't read or change messages.
- The first time, a person compares six digits on both devices. That is what keeps the relay from putting itself in between. From then on both devices know each other's key.
- The page at `code.norfbay.ai` comes from NorfBay too. Whoever can change that page could read what is typed there. Encryption can't prevent that, so nothing in the app or the docs may claim that NorfBay could *never* read messages. Say: "Encrypted between your devices. The relay can't read it."

## Sign-in

OpenID Connect at `https://auth.norfbay.com`, client `405438044854812684`, public client, code flow with PKCE (S256), state and nonce. Scope `openid email profile`, and `offline_access` on the computer only.

- The computer returns to `http://localhost:<port>/api/account/callback`. Its refresh token is only in the system's keychain.
- The page returns to `https://code.norfbay.ai/signed-in`. The ID token is only in `sessionStorage`, never in an address or `localStorage`.

The relay takes the ID token. It checks the RS256/ES256 signature with the issuer's keys, `iss`, `aud` (this client only), `azp` if it is there, `exp` and `iat`. An account is `iss` and `sub`, never the email address.

## Relay

`wss://link.norfbay.ai/v1/host` and `/v1/guest`. The subprotocols offered are `nb-link.1` and `token.<ID token>`; the relay answers `nb-link.1`. For browsers, `/v1/guest` takes only the origin `https://code.norfbay.ai`; `/v1/host` takes no `Origin` header at all. A socket ends when its token runs out. Then the client connects again with a new one.

Text messages are JSON between a client and the relay:

| From | Message | |
| --- | --- | --- |
| host | `{"t":"hello","host":"<id>","name":"<at most 60 characters>"}` | first message, within 10 s |
| relay → guest | `{"t":"hosts","hosts":[{"id","name"}]}` | at once and after every change; online ones only |
| guest | `{"t":"open","host":"<id>"}` | |
| relay → guest | `{"t":"opened","session":"<32 hex>","host":"<id>"}` | |
| relay → host | `{"t":"open","session":"<32 hex>"}` | |
| any | `{"t":"close","session":"<32 hex>"}` | passed on to the other side |
| relay | `{"t":"error","code":"..."}` | `no_host`, `too_many`, `bad_message` |

Ping: the text `ping` is answered with `pong` without waking the relay. Clients send it every 30 s and connect again when nothing came for 75 s.

Binary messages are `session (16 bytes) ‖ payload`, passed on unread to the other side of that session. One for a session the sender isn't part of, such as one that just closed, goes nowhere. Limits: 128 KiB a message, 10 hosts, 20 guests and 40 sessions an account. A second host with the same id replaces the first. Close codes: 4400 bad message, 4401 token, 4403 origin, 4408 no hello, 4409 replaced, 4429 too many, and 1013 when the relay can't reach the sign-in service to check a token: try again later.

A host id is `base64url(SHA-256(host identity key))`, without padding.

## Handshake

Every device has an ECDSA P-256 identity key that stays there: in the keychain, or in the browser as a `CryptoKey` that can't be exported (IndexedDB). Every session has new ECDH P-256 keys. Public keys are 65 bytes, uncompressed; signatures are 64 bytes (`r ‖ s`), over SHA-256. The first byte of a payload is its kind.

| | Payload |
| --- | --- |
| 1 guest → host | `01 ‖ commit` with `commit = SHA-256("nb-link commit" ‖ Ge ‖ Gi ‖ r)`, `r` 32 random bytes |
| 2 host → guest | `02 ‖ He ‖ Hi` |
| 3 guest → host | `03 ‖ Ge ‖ Gi ‖ r ‖ sign(Gi, "nb-link guest" ‖ th)` |
| 4 host → guest | `04 ‖ sign(Hi, "nb-link host" ‖ th)` |

`th = SHA-256("nb-link/1" ‖ session ‖ commit ‖ He ‖ Hi ‖ Ge ‖ Gi ‖ r)`

The host checks the commitment and the signature before it sends 4. The guest checks that `Hi` hashes to the host id it asked for, that it is the key it pinned if it knows this host, and the signature. Any failure ends the session, without saying why to the other side.

From the ECDH secret (32 bytes, the x coordinate): `HKDF-SHA-256(salt = th, ikm = secret, info, length)`:

- `"nb-link g2h"`, 32 bytes: key for guest → host
- `"nb-link h2g"`, 32 bytes: key for host → guest
- `"nb-link code"`, 4 bytes: big-endian number modulo 1,000,000, shown as six digits (`482 913`)

After that every payload is `05 ‖ AES-256-GCM(key, nonce = 00000000 ‖ counter as 8 bytes big-endian, no extra data)`. Each direction counts from 0. A message that doesn't open ends the session.

The six digits hold only if nobody can try often. So the host starts at most 10 handshakes a minute with keys it doesn't know, counted when it sends 2, has at most 3 unknown devices waiting, and forgets one after 10 minutes. Handshakes take at most 20 s.

[link-vectors.json](link-vectors.json) has an example with every step. Both sides test against it.

## Letting a device in

The host's first encrypted message is `{"t":"state","allowed":false,"name":"<host>"}`. The guest sends `{"t":"about","name":"iPhone, Safari"}`. While it isn't allowed, everything else from it is refused with `CANCEL`.

- **The computer** asks: "Allow *iPhone, Safari*? It must show **482 913**." Allow or Refuse. Only a person at the computer can answer. A device that is connected from elsewhere is refused, and so is an agent. (An agent with full access to a computer can do whatever its owner can there, so no check on that computer can hold it back for sure.)
- **The page** shows the same digits: "Allow it on *Mac Studio*, if it shows the same number", with a button "The numbers match".

The host says `{"t":"state","allowed":true}` after Allow. The page saves the host's key and starts only when both have agreed. The host saves the guest's key with its name and the account it came from. A device that is removed is cut off at once. Signing the computer out ends every connection and forgets all devices.

A saved device still needs the account: the relay brings only devices of the same account, so signing out of NorfBay or losing the account ends its access when the token runs out.

## Requests

What is encrypted is `kind (1) ‖ stream (4, big-endian) ‖ body`. The guest numbers streams from 1. Stream 0 is the connection.

| Kind | | Body |
| --- | --- | --- |
| `01` | control, stream 0 | JSON, as above |
| `10` | request | `{"method","path","headers":[[name,value]],"body":bool}` |
| `11` | body, both ways | at most 64 KiB |
| `12` | end of the body, both ways | |
| `13` | answer | `{"status","headers":[[name,value]]}` |
| `14` | cancel, both ways | `{"why"}` |
| `15` | credit | 4 bytes: how many more bytes may be sent |
| `20` | open a WebSocket | `{"path","protocols":[]}` |
| `21` | it is open | `{"protocol"}` |
| `22` / `23` | text / binary | `1` if more of this message follows, else `0`, then at most 64 KiB |
| `24` | close | `{"code","reason"}` |

Credit counts what `11`, `22` and `23` carry, without the first byte of `22` and `23`. Every stream starts with 1 MiB each way and the connection with 8 MiB each way (stream 0). The receiver gives credit back as it uses the data. At most 128 streams are open.

The host sends requests to its own server as `Caller::Linked` with the device's id. They pass the same checks as requests from a Tailscale device: what can only be done at the computer is refused. Paths must start with `/api/`. `Host`, `Origin`, `Cookie`, `Authorization`, proxy headers and everything that starts with `x-nb-` are taken out of what the guest sent.

## On the computer: `/api/account`

What the app's own settings use. Everything but `GET` works only at this computer, and never for an agent.

- `GET /api/account` → `{"offered": bool, "signed_in": bool, "name", "email", "link": {"on": bool, "state": "off" | "connecting" | "online" | "problem", "problem": string | null}, "waiting": [{"id", "name", "code": "482913", "asked_at"}], "devices": [{"id", "name", "allowed_at", "last_seen", "online"}]}`
- `POST /api/account/sign-in` → `{"url"}`, to open in the browser. Signing in turns the link on.
- `GET /api/account/callback`: where NorfBay comes back to. Shows a plain page that says it worked or why not.
- `DELETE /api/account/sign-in`: signs out, ends every connection, forgets all devices, revokes the refresh token.
- `PUT /api/account/link` `{"on": bool}`
- `POST /api/account/devices/{id}/allow` `{"code"}`: refused unless it is the code that device has now. `DELETE /api/account/devices/{id}`: refuses one that waits, removes one that was allowed.

After each change the event `{"type":"account_changed"}` goes out, and the app asks again.

`NB_LINK_URL` and `NB_LINK_ISSUER` replace the two addresses for tests. They count only when they point to this computer (`127.0.0.1` or `localhost`).
