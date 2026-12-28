# NB Code for iPad and iPhone

A window of its own for the NB Code that runs on your computer. The app has no interface of its own beyond connecting: it
shows the same page as a browser would, so it is always as new as the computer it talks to. What a browser can't do comes
from the app: notices of the device, the camera for the code, "Share to NB Code", a lock with Face ID, windows side by
side, a keyboard menu, and a demo with made-up projects for somebody without a computer.

```bash
cd ../web && bun install && bun run build && cd ../ios    # the demo is the built interface
python3 generate_xcodeproj.py   # after adding a file, or a new version in apps/web/package.json
tests/run.sh                    # addresses, codes, links and the list of computers, without a simulator
tests/ui.sh <simulator udid>    # taps through the app, Safari and sharing; start ../mobile/tests/computer.mjs first
./release.sh <folder>           # the archive and .ipa for App Store Connect, not uploaded
```

`xcrun devicectl device process launch --payload-url https://computer.tail1234.ts.net:7337 …` starts it on a computer
without typing. A link like `nbcode://connect?url=…` does the same, and asks first when the computer is new.

- `../mobile/page.js` runs in the page and stands in for the notices and the service worker that a page has in a browser.
  It takes the same messages as `apps/web/public/sw.js`; change both together. The Android app uses the same file.
- The Android app is in `../android` (`./release.sh <folder>` for the bundle). Its test is `../mobile/tests/android.mjs`.
- `../mobile/demo/` is the demo: the built interface, answered by a script from recorded made-up data. After a change to
  what the interface asks the computer, record it again with `node apps/mobile/demo/capture.mjs`.
- Notices come from the page, so they stop when iPadOS suspends the app, soon after it leaves the screen. NB Code on the
  home screen, added from Safari, gets them at any time.
- A yes, a no or an answer is kept by the page until NB Code has it (`apps/web/src/answers.ts`), and is taken once.
- iPadOS keeps ⌘, for its own settings.
