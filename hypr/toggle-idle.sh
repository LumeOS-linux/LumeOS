#!/bin/sh
# LumeOS idle inhibitor toggle. While active, a logind idle inhibitor prevents
# hypridle from triggering. Presence + live PID in /tmp/toggle-idle-inhibit.pid
# signals active inhibition.
PIDFILE=/tmp/toggle-idle-inhibit.pid
if [ -f "$PIDFILE" ]; then
    pid=$(cat "$PIDFILE" 2>/dev/null)
    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
        kill "$pid" 2>/dev/null
        rm -f "$PIDFILE"
        exit 0
    fi
    rm -f "$PIDFILE"
fi
systemd-inhibit --what=idle sleep infinity &
echo $! > "$PIDFILE"
