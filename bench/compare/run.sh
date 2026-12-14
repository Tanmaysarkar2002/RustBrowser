#!/bin/bash
# One benchmark run: the same session in one browser, sampled once a second.
# usage: run.sh ferro|chrome|firefox OUT_PREFIX
# Needs Xvfb, xdotool and ImageMagick's `import`; the corpus server on port
# 8765 (bench/corpus/serve.py); node with playwright (Chrome) or
# puppeteer-core (Firefox). The browser runs as $RUN_AS (Chromium's sandbox
# refuses root). Paths: FERRO_DIR (a built ferro with CEF's files beside it),
# CHROME, FIREFOX, and the profiles CHROME_PROFILE, FIREFOX_PROFILE.
# Writes OUT.csv (monitor.py), OUT.marks (phase times), OUT.log and screenshots.
set -u
browser=$1; out=$2
here=$(cd "$(dirname "$0")" && pwd)
RUN_AS=${RUN_AS:-rb}
D=:98
Xvfb $D -screen 0 1280x800x24 -nolisten tcp >/dev/null 2>&1 &
XPID=$!
sleep 1; chmod o+rw /tmp/.X11-unix/X98 2>/dev/null
rm -f "$out.marks"
as_user() { su "$RUN_AS" -s /bin/bash -c "export DISPLAY=$D HOME=$(eval echo ~$RUN_AS); $1"; }

# Sample from before the browser starts until the run ends.
python3 "$here/monitor.py" "$out.csv" 900 "$browser" &
MPID=$!
case $browser in
  ferro)
    as_user "cd ${FERRO_DIR:?} && exec ./ferro --no-session --freeze-after=125 --discard-after=180 --keep-warm=0" > "$out.log" 2>&1 &
    sleep 15
    while IFS= read -r line; do
      cmd=${line%% *}; arg=${line#* }
      case $cmd in
        sleep) sleep "$arg" ;;
        click) DISPLAY=$D xdotool mousemove $arg click 1 ;;
        key) DISPLAY=$D xdotool key "$arg" ;;
        type) DISPLAY=$D xdotool type --delay 30 -- "$arg" ;;
        mark) echo "$arg $(date +%s.%N)" >> "$out.marks" ;;
        shot) DISPLAY=$D import -window root "$out-$arg.png" 2>/dev/null ;;
      esac
    done < <(grep -v '^#' "$here/ferro-steps.txt")
    ;;
  chrome)
    as_user "exec ${CHROME:?} --user-data-dir=${CHROME_PROFILE:?} --no-first-run --no-default-browser-check --remote-debugging-port=9333 --load-extension=$here/ext --window-size=1280,800" > "$out.log" 2>&1 &
    sleep 15
    NODE_PATH=${NODE_PATH:-$(npm root -g)} node "$here/chrome-run.js" "$out.marks" "$out" > "$out.driver.log" 2>&1
    ;;
  firefox)
    as_user "exec ${FIREFOX:?} --profile ${FIREFOX_PROFILE:?} --no-remote --remote-debugging-port=9334 --width=1280 --height=800" > "$out.log" 2>&1 &
    sleep 15
    NODE_PATH=${NODE_PATH:-$(npm root -g)} node "$here/firefox-run.js" "$out.marks" "$out" > "$out.driver.log" 2>&1
    ;;
esac
DISPLAY=$D import -window root "$out-final.png" 2>/dev/null
kill $MPID 2>/dev/null
pkill -TERM -u "$RUN_AS" -x "$browser"; sleep 3; pkill -KILL -u "$RUN_AS" -x "$browser"
kill $XPID 2>/dev/null; wait 2>/dev/null
