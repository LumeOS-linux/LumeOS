#!/usr/bin/env bash
# net-via.sh — picks WHICH path the machine uses to reach the internet: Wi-Fi,
# the wired NIC, or a phone sharing mobile data over USB (tethering).
#
#   net-via.sh          shows the active path
#   net-via.sh wifi     forces Wi-Fi
#   net-via.sh lan      forces the wired NIC
#   net-via.sh cel      forces the tethered phone
#   net-via.sh auto     re-enables every path, lowest metric wins
#
# Each mode DISCONNECTS the paths it doesn't want instead of racing route
# metrics. Reason: NetworkManager gives every ethernet device the same default
# metric (100), and USB tethering IS an ethernet device — with a cable and a
# phone plugged at once the two default routes tie, and the winner falls out
# of kernel route ordering rather than out of any preference. Disconnecting
# leaves exactly one answer.
#
# This is the single source of truth for the switching policy — the shell's
# Uplink service shells out to this file instead of reimplementing it.
# `nmcli device disconnect` on an inactive device exits 6, hence the guards.

set -u

# The tethered phone, found by DRIVER: the interface name depends on which USB
# port it landed on (enp4s0f3u2, enx8a1f...) and the phone randomizes its MAC on
# every connection, so neither is a stable handle. The driver is.
tether_dev() {
    local d drv
    for d in /sys/class/net/*; do
        [ -e "$d/device/driver" ] || continue
        drv=$(basename "$(readlink -f "$d/device/driver")")
        case "$drv" in
            rndis_host|cdc_ncm|cdc_ether|ipheth)
                basename "$d"
                return 0
                ;;
        esac
    done
    return 1
}

# The real wired NIC: an ethernet device NetworkManager manages that isn't the
# tether. The unmanaged filter keeps container veth pairs out — they also
# report type "ethernet".
lan_dev() {
    command -v nmcli >/dev/null 2>&1 || return 0
    local t d type state
    t=$(tether_dev) || t=""
    nmcli -t -f DEVICE,TYPE,STATE device 2>/dev/null | while IFS=: read -r d type state; do
        [ "$type" = ethernet ] || continue
        [ "$state" = unmanaged ] && continue
        [ "$d" = "$t" ] && continue
        echo "$d"
        break
    done
}

wifi_dev() {
    command -v nmcli >/dev/null 2>&1 || return 0
    local d type
    nmcli -t -f DEVICE,TYPE device 2>/dev/null | while IFS=: read -r d type; do
        [ "$type" = wifi ] || continue
        echo "$d"
        break
    done
}

# NetworkManager device states: 20 unavailable (exists but no link — an
# ethernet port with no cable sits here), 30 disconnected (usable), 100
# connected. Two different questions, two guards:
#   ready  — can this path carry traffic at all? guards the MODE (asking for
#            the wired NIC with no cable must refuse, not silently fall through
#            to Wi-Fi)
#   active — is it up right now? guards disconnect, which exits 6 on an
#            inactive device
_state() {
    command -v nmcli >/dev/null 2>&1 || return 0
    nmcli -t -f GENERAL.STATE device show "$1" 2>/dev/null | cut -d: -f2 | cut -d' ' -f1
}

ready() {
    local s
    [ -n "${1:-}" ] || return 1
    s=$(_state "$1")
    [[ "$s" =~ ^[0-9]+$ ]] && [ "$s" -ge 30 ]
}

active() {
    local s
    [ -n "${1:-}" ] || return 1
    s=$(_state "$1")
    [[ "$s" =~ ^[0-9]+$ ]] && [ "$s" -gt 30 ]
}

# Remembers what it took down so a failed switch can be rolled back — asking
# for a path that turns out to be dead must not cost you the one you had.
UNDO=()
down() {
    active "${1:-}" || return 0
    nmcli device disconnect "$1" >/dev/null 2>&1
    UNDO+=("$1")
    return 0
}

# Never "connect" a device that is already connected: nmcli REACTIVATES it —
# the link drops and comes back, which on the path you are already using is a
# self-inflicted outage (and long enough for the check below to call it a
# failure).
up() {
    local s
    [ -n "${1:-}" ] || return 0
    s=$(_state "$1")
    if [ "${s:-0}" != "100" ]; then
        nmcli device connect "$1" >/dev/null 2>&1
    fi
    return 0
}

default_dev() {
    command -v ip >/dev/null 2>&1 || return 0
    ip -4 route show default 2>/dev/null | awk 'NR==1{for(i=1;i<=NF;i++) if($i=="dev") print $(i+1)}'
}

status() {
    if ! command -v ip >/dev/null 2>&1; then
        echo "ip command not found" >&2
        return 1
    fi
    local dev conn n m
    dev=$(default_dev)
    if [ -z "$dev" ]; then
        echo "no default route — no way out to the internet"
        return 1
    fi
    if [ -n "$T" ] && [ "$dev" = "$T" ]; then
        echo "out via: PHONE (USB tethering, $dev)"
    elif [ -n "$L" ] && [ "$dev" = "$L" ]; then
        echo "out via: WIRED ($dev)"
    elif [ -n "$W" ] && [ "$dev" = "$W" ]; then
        conn=""
        if command -v nmcli >/dev/null 2>&1; then
            conn=$(nmcli -t -f GENERAL.CONNECTION device show "$dev" 2>/dev/null | cut -d: -f2)
        fi
        echo "out via: WI-FI (${conn:-$dev})"
    else
        echo "out via: $dev"
    fi
    ip -4 route show default 2>/dev/null | sed 's/^/  /'
    # Ties are silent otherwise: two default routes at the same metric look
    # fine in the output and behave unpredictably.
    n=$(ip -4 route show default 2>/dev/null | wc -l)
    m=$(ip -4 route show default 2>/dev/null | awk '{for(i=1;i<=NF;i++) if($i=="metric") print $(i+1)}' | sort -u | wc -l)
    if [ "$n" -gt 1 ] && [ "$m" -eq 1 ]; then
        echo "  ! default routes tied on the same metric — kernel ordering decides, not you"
    fi
    return 0
}

need_tools() {
    if ! command -v nmcli >/dev/null 2>&1; then
        echo "nmcli not found" >&2
        exit 1
    fi
    if ! command -v ip >/dev/null 2>&1; then
        echo "ip command not found" >&2
        exit 1
    fi
}

T=$(tether_dev) || T=""
L=$(lan_dev)
W=$(wifi_dev)
WANT=""

case "${1:-status}" in
    wifi|wi-fi|wlan)
        need_tools
        if [ -z "$W" ]; then
            echo "no Wi-Fi device" >&2
            exit 1
        fi
        # Radio off is a recoverable "not ready": turn it back on rather than
        # refusing — the whole point of asking for Wi-Fi is to be on Wi-Fi.
        if [ "$(nmcli -t -f WIFI radio 2>/dev/null)" != "enabled" ]; then
            nmcli radio wifi on >/dev/null 2>&1
        fi
        WANT="$W"
        down "$T"
        down "$L"
        up "$W"
        ;;
    lan|cabo|eth|ethernet)
        need_tools
        if [ -z "$L" ]; then
            echo "no wired NIC on this machine" >&2
            exit 1
        fi
        if ! ready "$L"; then
            echo "$L has no link — cable unplugged?" >&2
            exit 1
        fi
        WANT="$L"
        down "$T"
        up "$L"
        ;;
    cel|celular|phone|usb|tether)
        need_tools
        if [ -z "$T" ]; then
            echo "no tethering interface — cable plugged and tethering on?" >&2
            exit 1
        fi
        if ! ready "$T"; then
            echo "$T has no link — is tethering still on in the phone?" >&2
            exit 1
        fi
        WANT="$T"
        down "$L"
        up "$T"
        ;;
    auto)
        need_tools
        up "$T"
        up "$L"
        up "$W"
        ;;
    status|"")
        status
        exit $?
        ;;
    *)
        echo "usage: net-via.sh [wifi|lan|cel|auto|status]" >&2
        exit 2
        ;;
esac

# Wait for the route to actually move instead of sleeping a fixed amount:
# DHCP on a cold link takes a few seconds, and NetworkManager transiently adds
# a +20000 metric penalty to a device whose connectivity check hasn't come back
# yet — a fixed sleep lands inside that window and reports a false failure.
if [ -n "$WANT" ]; then
    i=0
    while [ "$i" -lt 40 ]; do
        [ "$(default_dev)" = "$WANT" ] && break
        i=$((i + 1))
        sleep 0.2
    done
else
    sleep 1
fi

status

# Asking for a path and landing on another one is a failure, not a detail:
# without this check the caller (and the shell pill) reads exit 0 while the
# traffic quietly went out the wrong way.
[ -n "$WANT" ] || exit 0
now=$(default_dev)
if [ "$now" != "$WANT" ]; then
    echo "  ! asked for $WANT, default route is on ${now:-nothing}" >&2
    if [ "${#UNDO[@]}" -gt 0 ]; then
        for u in "${UNDO[@]}"; do
            up "$u"
        done
        echo "  ! rolled back: ${UNDO[*]}" >&2
    fi
    exit 1
fi
