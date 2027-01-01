# NB Code remote desktop for macOS

Build this client on a Mac with Xcode command line tools. It opens the NB Code website served by one trusted computer in a native WebKit window. Use that computer’s HTTPS Tailscale address. Do not put an access key, pairing link, query string or path in the address.

```sh
./test.sh
./build.sh https://computer.tailnet.ts.net:7337 "$HOME/Desktop/NB Code Remote.app"
```

The build uses a local ad hoc signature. The destination must be new. Keep the built app out of source control. The server address lives in its signed Info.plist, outside NB Code's server data. To use another computer, build a separate client with its address. Use only one trusted server per client.

The client has no daemon, updater, native command bridge or local access key. It cannot launch a local server, even when the remote server is unavailable. Tailscale and the server handle access as in a browser. A new device can require approval. WebKit remembers site data in the remote client’s own app container. Use **View → Reconnect** or **Retry** if the server is offline. Files, tools, models and background work stay on the server. Local desktop-only integrations are unavailable.

## Choose a server at launch

The selectable **NB Code Connect** build has two entry points.

- **Connect to server** takes either a trusted HTTPS address or a complete one-time HTTPS link. A link opens in a single step. Only the origin is remembered. The next launch remembers the address but waits for a choice. **View → Choose Server** returns to the chooser. A connection failure offers Retry and never starts local work.
- **Start local server** asks for confirmation, then opens the bundled desktop app with its own data in `~/Library/Application Support/NB Code Connect/Local` and loopback port 7348. This is a separate workspace. It does not import the contents of a previous server. Its background jobs can continue after a window closes.

Each browser has its own approval. Match the number in the owner window on the server, or use **View → Pair This Mac** and paste a fresh HTTPS link for another device from the server's `nb open` command. Only a one-time link for the selected server is accepted. Keep the link private. NB Code redeems it through the same web flow as in the browser.

To build, supply a complete signed local app. The Mac connection CI job verifies and bundles the public Apple Silicon 0.16.8 release and tests both modes on macOS. The wrapper uses local signing, without Apple notarization.

```sh
./build.sh --choose "$HOME/Desktop/NB Code Connect.app" "/absolute/path/to/NB Code.app"
```

## On Windows

[windows-connect](../windows-connect) is the same client for Windows, with a start page instead of the two buttons.

- It opens the computer that was used last. While that one doesn't answer, it keeps asking and opens it as soon as it does.
- The computer's name in the title bar opens the list of computers: those used before, and those on the owner's own Tailscale account where NB Code answers on port 7337. **Add a computer** takes an address or a one-time link. Only addresses are remembered.
- **This PC** starts the bundled desktop app with its own data and port 7348, in a window of its own. The list of computers stays in the taskbar. Nothing starts it but a click.
- The start page is part of the program and may talk to the window. The page of a computer may not.
