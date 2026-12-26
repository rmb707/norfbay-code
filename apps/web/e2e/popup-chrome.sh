#!/bin/sh
# Like hidden-chrome.sh, and pages may open tabs without a click.
exec "$(dirname "$0")/hidden-chrome.sh" --disable-popup-blocking "$@"
