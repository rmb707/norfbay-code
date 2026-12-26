#!/bin/sh
# For checks of a Chrome with a window: NB Code takes this for one, and nothing shows up on the screen. Its own without
# a window start with --headless=new, which means the same.
exec "$(dirname "$0")/listening-chrome.sh" --headless "$@"
