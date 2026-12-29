#!/bin/sh
# Chrome with a port as well, over which a check does what a person would do in it. NB Code talks to its own over a pipe
# and opens none. With NB_BROWSER_NO_PORT this one doesn't either.
[ -n "$NB_BROWSER_NO_PORT" ] || set -- --remote-debugging-port=0 "$@"
# A check can have pages with encryption, as real sites do, but its certificate is its own.
[ -z "$NB_BROWSER_ANY_CERTIFICATE" ] || set -- --ignore-certificate-errors "$@"
# A sandbox has no keychain, and on a Mac Chrome would ask the person at the screen about that.
[ "$(uname)" != Darwin ] || set -- --use-mock-keychain "$@"
for chrome in "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" /usr/bin/google-chrome /usr/bin/chromium; do
  [ -x "$chrome" ] && exec "$chrome" "$@"
done
