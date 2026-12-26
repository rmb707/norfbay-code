#!/bin/sh
# Chrome with a port as well, over which a check does what a person would do in it. NB Code talks to its own over a pipe
# and opens none. With NB_BROWSER_NO_PORT this one doesn't either.
[ -n "$NB_BROWSER_NO_PORT" ] || set -- --remote-debugging-port=0 "$@"
for chrome in "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" /usr/bin/google-chrome /usr/bin/chromium; do
  [ -x "$chrome" ] && exec "$chrome" "$@"
done
