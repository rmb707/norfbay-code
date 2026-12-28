# Show and tell

Circle something in any app, say what you mean, and go on. The agent gets it while it works.

A shortcut (⌃⌥S unless changed) opens a small chat over whatever is on the screen. "Show" lets the person draw around something. A picture of it goes with the next message, together with the app, the window and what lies under the line. The agent's own cursor shows where it points or clicks on this Mac.

NB Code takes a picture only when someone has drawn a line. A click without a line ends the drawing. The picture shows the window that has most of the line, with its sheets and menus. On the desktop or the menu bar it shows only the place around the line, not everything else that is open. Nothing is recorded, and nothing is kept that was not sent. If NB Code crashes while it takes a message, the next start removes the pictures of that message, unless the message is in its thread.

## Parts

| Part | Where | Does |
|---|---|---|
| Helper | `crates/nb-core/native/show/*.swift`, in `NB Code Screen.app`, started with `--show` | Shortcut, chat, drawing, pictures, dictation, agent's cursor |
| Daemon | `crates/nb-daemon/src/show.rs` | Starts the helper, tells it about one thread, takes messages |
| Page | Settings and the + menu of the message box | On and off, shortcut, permissions, "Show and tell" |

The helper is a second process of `NB Code Screen.app`, so macOS asks for one Screen Recording permission and not two, and a crash here never stops agents that use the screen. It runs only while the setting is on. Its life is its socket: it ends when the socket closes, and the daemon starts it again.

What the chat holds goes on to the next helper: the text, whether it was open, the marks, a dictation and a message on its way. It is in one file in the user's temporary folder that only the user can read. The next helper deletes the file as it reads it, and uses nothing older than 2 minutes.

## Socket: `GET /api/show/ws`

The helper gets `--show --daemon http://127.0.0.1:<port> --key-file <path>` and sends the key in `X-NB-Key`. Only that key opens the socket: no page, guest or agent. One JSON object in each message.

From the daemon:

```
{"type":"hello","shortcut":"ctrl+alt+s","thread":Thread|null,"threads":[Thread]}   first, and after each change of these
{"type":"state","thread_id":"…","status":"working|idle|needs_input|failed","step":"Reads main.rs"|null}
{"type":"said","thread_id":"…","message_id":"…","from":"person|agent","text":"all of it so far","done":false}
{"type":"open","draw":true}                                       the page asks for the chat
{"type":"cursor","thread_id":"…","name":"Game Builder","x":812,"y":440,"does":"move|click|type|scroll|drag"}
{"type":"cursor_gone","thread_id":"…"}
{"type":"off"}                                                   turned off: the helper ends and keeps nothing
{"type":"make_way","id":"…","keys":false,"points":[[812,440]]}     an agent is about to use the mouse or the keyboard
Thread = {"id":"…","title":"…","project":"…","status":"…"}
```

While the chat is closed the daemon sends only `cursor`, `cursor_gone`, `open` and a `hello` for a changed setting, so agents at work never wake the helper. `opened` brings `hello` and `state` up to date.

`said` comes at most 8 times a second, and only for the chosen thread while the chat is open. After `choose` or `opened` the last few messages come first. Positions are points of the whole desktop with the origin at the top left, as `CGEvent` has them.

From the helper:

```
{"type":"opened"} {"type":"closed"}          whether anybody looks at the chat
{"type":"choose","thread_id":"…"}
{"type":"stop","thread_id":"…"}
{"type":"open_thread","thread_id":"…"}      in the desktop app, which comes to the front
{"type":"trouble","what":"shortcut|screen_recording|microphone","text":"…"}
{"type":"trouble_over","what":"…"}
{"type":"way","id":"…","free":true,"why":null}     the answer to make_way
```

## Agents at the same mouse and keyboard

Agents click and type with system-wide events, so theirs can land in the chat. All of them carry a mark (`AgentInput`), and the chat drops what has it: nothing an agent does is ever sent as the person's word. For the agent's work not to get lost there, the daemon asks with `make_way` before each click, move, drag, scroll, key and text on this Mac, but only while the chat is open. `ax_press` and `ax_setvalue` need no mouse or keyboard and don't ask.

- The person draws, holds the mouse button in the chat or has its menu open: the agent waits.
- A point is under the chat: the chat lets the mouse through for 1 second, or 2 for a drag. Without keys and points the agent scrolls where the mouse is, and that place counts.
- The agent types and the chat has the keyboard: 3 seconds after the person's last key or click in the chat, the app in front gets the keyboard back. The chat stays where it is.

After 5 seconds of waiting the answer is `"free":false` with the reason. The action then fails with it, and nothing was clicked or typed. Without an answer in 6.5 seconds the agent goes on.

## Message: `POST /api/show/send`

```
{"thread_id":"…","client_id":"uuid, the same for a repeat","text":"this kinda world","marks":[Mark]}
Mark = {"picture":"JPEG in base64","detail":"the same or null","app":"Firefox","window":"3d games","url":"… or null","thing":"what lies under it, or null"}
```

It reaches an agent that works at its next step, and starts a turn otherwise. A repeated `client_id` is sent once, also after a restart of the daemon. If that one stopped while it took the message, the answer is 409: only the person can see in the thread whether it is there. `picture` is the window with the line on it, `detail` what is inside the line at full size. Until Send both are only in the helper. The daemon saves them in `attachments` with the message, and deletes them again if the message is refused. Names of windows, addresses and things come from other programs: the message shows them as quoted text, never as the person's words. `/remember` and `/goal` take only what the person wrote.

Dictation uses `POST /api/voice/transcribe`, as the page does. While the chat listens, the shortcut draws and doesn't close it. Closing it finishes the dictation, and the words are there when it opens again. A recording stays in memory until it is written down, so "Try again" loses nothing.

## Limits, measured by `scripts/show-bench.sh`

| What | At most |
|---|---|
| Processor time while nobody uses it | 0.1 % of one core, no timers |
| Memory while nobody uses it | 40 MB |
| Shortcut to visible chat | 50 ms |
| End of the line to picture in the chat | 150 ms |
| Drawing | every frame of the display, under 15 % of one core |
| Agent's cursor at rest | no processor time |
