# NB Code in a company

Two things help a company that lets its people use NB Code: they sign in with their company account, and there is a record of what was done. Both are off until someone turns them on.

## Company sign-in

NB Code speaks OpenID Connect, as Okta, Microsoft Entra, Google Workspace and Keycloak do. It doesn't speak SAML; those services offer both.

Add NB Code at your service as a **native** (or desktop) app without a secret, with the authorization code flow and PKCE, and let it come back to `http://localhost:7337/api/company/callback`.

| Service | Address (`issuer`) | Good to know |
| --- | --- | --- |
| Okta | `https://acme.okta.com` | Allow refresh tokens. For groups, add a `groups` claim. |
| Microsoft Entra | `https://login.microsoftonline.com/<tenant ID>/v2.0` | Platform "Mobile and desktop applications". Groups arrive as IDs, app roles by name; both can be in `groups`. |
| Google Workspace | `https://accounts.google.com` | Needs `domains` and the client secret of the desktop app, and sends no groups. |

**On one computer:** Settings → Company → Set up. It is saved once you signed in with it, so you can't lock yourself out. Whoever uses this account can remove it again, so it is for small teams and for trying it.

**On every computer:** put this file there with your device management. It has to belong to root, and only root may change it. On Windows the file and its folder have to belong to an administrator, and users may only read them.

- macOS: `/Library/Application Support/NB Code/company.json`
- Linux: `/etc/nb-code/company.json`
- Windows: `C:\ProgramData\NB Code\company.json`. Windows lets every user add files to a new folder there, so take that right away: `icacls "C:\ProgramData\NB Code" /inheritance:r /grant *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F *S-1-5-32-545:(OI)(CI)RX`

```json
{
  "name": "Acme",
  "sign_in": {
    "issuer": "https://acme.okta.com",
    "client_id": "0oa1example",
    "domains": ["acme.com"],
    "groups": ["Engineering"],
    "hours": 12
  },
  "activity": {
    "keep_days": 365,
    "send_to": "https://logs.acme.com/nb-code",
    "send_token": "a token that can only add entries"
  }
}
```

Settings → Company → For every computer writes it for you. A change counts within seconds. A file with a mistake in it closes NB Code and says what is wrong.

What happens:

- Until someone signs in, NB Code shows only the sign-in, answers nothing else, and no agent starts.
- `hours` after a sign-in it asks again. An agent that is working then finishes its reply.
- If your service gives refresh tokens, NB Code asks it every 15 minutes whether the person is still allowed in. If not, it closes and stops the agents. Without them, access ends when `hours` are over.
- Without a network, a sign-in goes on until `hours` are over.

## Activity log

It has sign-ins, messages (that one was sent, not what it said), the start and end of each agent's turn, what agents ran, what people allowed, changes to settings, projects, keys and devices, and refused requests. Each entry says who, when, from which device and whether an agent did it.

It has no prompts, answers or contents of files. The commands that agents ran are in it, shortened and without what looks like a secret. Commands typed into the terminal are not: only that one was opened.

Settings → Company shows, searches and exports it as CSV or JSON. **Check** says whether an entry was changed or taken out.

With `send_to`, new entries go to your log system within seconds, as `{"app", "computer", "entries": [...]}` with the token as `Authorization: Bearer`. An address with `/services/collector` gets the form that Splunk's HTTP Event Collector takes. What can't be sent waits.

## What this doesn't do

- **An administrator of the computer can go around both.** NB Code runs as the person who uses it. The file binds people who can't change system files, and even they own the files of their own account, the log among them. So send the log to another system if you have to rely on it.
- Agents have their own accounts, for example at Anthropic, OpenAI or GitHub. This doesn't manage those.
- There is no page that shows all computers together. Your log system does that.
