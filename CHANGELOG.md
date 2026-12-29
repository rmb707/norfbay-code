# NB Code changelog

## 0.16.7

December 29, 2026 · [Compare with 0.16.6](https://github.com/rmb707/norfbay-code/compare/9875f41...v0.16.7)

### Website sign-ins on Mac

- **Sign-ins → Connect login** lets you choose one account from Mac Keychain, password manager AutoFill where available, or an existing Google or Apple password CSV. Review the site and account before allowing agents to sign in without prompting each time. The approved copy stays on your Mac.
- A background login now dismisses the waiting prompt. Two tabs waiting on the same site in one profile share a single request. NB Code prefers the approved login when the same account has several matches.
- Switch a login back to **Ask each time** from the Sign-ins list. Sandboxed agents still need approval. [Read the security limits](SECURITY.md#passwords-in-the-built-in-browser).

### Browser and dictation

- Mac, Windows, and Linux installers now include NB Browser. Supervised browsing, private previews, recording, and screenshots use the bundled engine. A sign-in page can open in a separate NB Code window.
- The dictation bar shows microphone activity and offers a way to switch inputs when it hears silence. Mac capture handles unsupported audio settings, selects the active microphone channel, and avoids adding silence when converting 48 kHz audio to 16 kHz.

### Models and long sessions

- Connect Kimi, GLM, Mistral, and DeepSeek directly. Check usage and balances where the provider reports them.
- Find local llama.cpp, vLLM, and MLX servers and see which models fit in memory.
- Agents recheck rate limits after a reset. Long conversations retain fewer offscreen messages and cached media in memory.

## 0.16.6

December 28, 2026 · [Source](https://github.com/rmb707/norfbay-code/commit/9875f41)

- Bundled NB Browser on Apple silicon Macs.
- Kept passwords rejected by a site as untested, preserving the previous working login.
