# NB Code Companion

Sends code and problems from VS Code to your agents in NB Code. It also works in editors that are built on VS Code, such as
Cursor. NB Code has to run on the same computer.

- **Send Selection** (⌘⌥N, or Ctrl+Alt+N): the selected lines, or the line you are in, with their file and line numbers. You
  choose the thread, or start a new one, and can add what you want done.
- **Send Problem**: the error or warning at the cursor, with its line.
- **The status bar** shows how many threads of this project are working. A click lists them and opens the one you choose.

The project is the one in NB Code whose folder you have open. If NB Code runs on another port, change `nbCode.address` in the
settings. If it keeps its data in another folder, start the editor with `NB_CODE_HOME` set to that folder: the companion finds the
key there that NB Code wants from every program, and only sends it to this computer.

## Try it

```bash
npm install
npm run build
code --extensionDevelopmentPath="$PWD"
```

To install it for good: `npx @vscode/vsce package`, then `code --install-extension nb-code-companion-0.1.0.vsix`.
