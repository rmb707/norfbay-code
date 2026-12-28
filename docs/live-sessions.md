# Work with an agent in a thread

## Use the same page

Ask the agent to open a site and leave a live preview in its reply. **Take over** lets you click, type and scroll. **Give back** lets the agent continue from what you changed. It must look at the page again before acting. Only one open view can hold control at a time.

**Pause viewing** stops the picture stream. The page can keep running. **Close page** ends the session. A link copied into another chat grants no access.

When using the MCP tools, call `computer_open` and put the returned `live_markdown` on its own line. Leave the session open. The optional `fast` mode reads public text without an account and needs the NB Browser binary. It creates no interactive session.

## Open the Browser panel

Choose **Browser** beside a thread. Under **In this thread**, choose the view you need.

| View | When to use it |
| --- | --- |
| **Compare side by side** | Enter the local address of your app. The phone and laptop views open in separate temporary profiles. Sign in as different people or change either size. **Stop both** deletes their temporary profiles. |
| **Private preview** | On a Mac or Linux, open an approved website on an SSH server. The browser runs on the NB Code host and reaches the site through SSH. Only you can see and control the preview. **Stop** closes the browser and tunnel, leaving the server running. |
| **Background program** | On a Linux host with bubblewrap and Xvfb, choose an action from the project. Check its command before allowing it. The program gets its own display, a read-only project and no network. **Actual size** helps with small text. **End** closes the program. |

The private preview list lives in `private-previews.json` in the NB Code home. The empty panel gives you an example with the current project's ID. Keep the file writable only by its owner. Use a host already set up in your SSH settings and an HTTP port on that host's loopback interface. No password belongs in the file. Removing a site from the list closes its preview. Keep untrusted agents in the sandbox.

An MCP agent can use `nb_action_run` with `do` set to `open_window` for an already approved project action. Use `computer_observe` with `host` set to `thread-desktop`, then `computer_act` with the returned `state_id`. Observe again after a handoff. To close that window, use `nb_action_run` with `do` set to `close_window` and the session ID as `action`.

## Review and recover

- Select a step in a browser recording to seek to it. Playback sends nothing to the site. If the video is unavailable, the list of steps is still usable.
- Pin a point on a 3D model and choose **Add to message** to put the location and your note into a draft. A saved point recalls the view on this device only while the file matches.
- Opening a running project action again returns the existing run. Use **Restart** for a new execution. An interrupted run reports what it saved. Check what happened before retrying an action with external effects.
