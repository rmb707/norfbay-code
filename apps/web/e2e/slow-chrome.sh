#!/bin/sh
# Chrome on a busy computer: it takes long to start for the account in the folder that NB_BROWSER_SLOW names, and ends at
# once for the one that NB_BROWSER_BROKEN names.
for folder in "$@"; do
  case $folder in
    --user-data-dir=*/"$NB_BROWSER_SLOW"/chromium) sleep 25 ;;
    --user-data-dir=*/"$NB_BROWSER_BROKEN"/chromium) exit 3 ;;
  esac
done
exec "$(dirname "$0")/listening-chrome.sh" "$@"
