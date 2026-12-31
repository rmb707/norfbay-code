# NB Code remote desktop for macOS

Build this client on a Mac with Xcode command line tools. It opens the NB Code website served by one trusted computer in a native WebKit window. Use that computer’s HTTPS Tailscale address. Do not put an access key, pairing link, query string or path in the address.

```sh
./test.sh
./build.sh https://computer.tailnet.ts.net:7337 "$HOME/Desktop/NB Code Remote.app"
```

The build uses a local ad hoc signature. The destination must be new. Keep the built app out of source control. The server address lives in its signed Info.plist, outside NB Code's server data. To use another computer, build a separate client with its address. Use only one trusted server per client.

The client has no daemon, updater, native command bridge or local access key. It cannot launch a local server, even when the remote server is unavailable. Tailscale and the server handle access as in a browser. A new device can require approval. WebKit remembers site data in the remote client’s own app container. Use **View → Reconnect** or **Retry** if the server is offline. Files, tools, models and background work stay on the server. Local desktop-only integrations are unavailable.
