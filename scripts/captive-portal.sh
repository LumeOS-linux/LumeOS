#!/usr/bin/env bash
# captive-portal.sh — let a hotel/airport Wi-Fi login page through, then lock back down.
#
# Why this exists: two things on a hardened desktop break captive portals.
#   * systemd-resolved with DNSOverTLS=yes (strict) only talks TLS to the
#     configured resolvers, which the portal blocks before login — so no name
#     resolves and the browser never gets redirected to the login page.
#   * Tailscale's netfilter drops packets FROM 100.64.0.0/10 arriving on any
#     interface but tailscale0, and some portals live in exactly that range
#     (e.g. 100.127.127.127) — the login page then loads forever.
# lume-shell probes, and on a portal asks this helper to relax DNS on the
# Wi-Fi link only.
#
# This file is two things:
#   * the INSTALLER (run from the repo):
#       sudo bash scripts/captive-portal.sh --install   # helper + sudoers
#       bash scripts/captive-portal.sh --status          # read-only check
#       sudo bash scripts/captive-portal.sh --remove
#   * the HELPER, once installed as /usr/local/bin/lume-captive:
#       sudo -n /usr/local/bin/lume-captive prepare <iface>   # link DNS = DHCP's, no DoT
#       sudo -n /usr/local/bin/lume-captive restore <iface>   # back to the global policy
#   plus an unprivileged probe, run directly:
#       bash scripts/captive-portal.sh probe [iface]
#       -> "online" | "portal <url>" | "offline" | "nodns"
#
# The sudoers rule points at the root-owned COPY, never at this user-writable
# script (a NOPASSWD rule on a user-writable file is a root shell for whoever
# edits it).

set -euo pipefail

DEST=/usr/local/bin/lume-captive
SUDOERS=/etc/sudoers.d/lume-captive
PROBE_HOST=connectivitycheck.gstatic.com

need_root() {
    if [ "$(id -u)" -ne 0 ]; then
        echo "run as root (sudo)" >&2
        exit 1
    fi
}

# The interface name ends up in resolvectl/nmcli argv as root: accept only
# what a real netdev name can be (reject leading '.' such as '.' and '..').
check_iface() {
    if [[ ! "${1:-}" =~ ^[A-Za-z0-9][A-Za-z0-9._-]{0,14}$ ]]; then
        echo "bad interface: ${1:-}" >&2
        exit 2
    fi
    if [ ! -e "/sys/class/net/$1/ifindex" ]; then
        echo "no such interface: $1" >&2
        exit 2
    fi
}

wifi_iface() {
    command -v nmcli >/dev/null 2>&1 || return 0
    nmcli -t -f DEVICE,TYPE,STATE device 2>/dev/null \
        | awk -F: '$2=="wifi" && $3=="connected" {print $1; exit}' || true
}

# 100.64.0.0/10 — carrier-grade NAT, also Tailscale's range. A public resolver
# never answers that for a Google name, so seeing it means DNS is hijacked.
is_cgnat() {
    local a b
    IFS=. read -r a b _ <<<"$1"
    [[ "${a:-}" =~ ^[0-9]+$ && "${b:-}" =~ ^[0-9]+$ ]] && [ "$a" -eq 100 ] && [ "$b" -ge 64 ] && [ "$b" -le 127 ]
}

# Ask the network's OWN resolver (the DHCP one), not systemd-resolved: with
# strict DoT the latter cannot resolve anything behind a portal, which is the
# whole problem. Then fetch Google's 204 endpoint on that answer.
probe() {
    local iface dns ip out code url
    iface="${1:-$(wifi_iface)}"
    if [ -z "$iface" ]; then
        echo offline
        return
    fi
    if ! command -v nmcli >/dev/null 2>&1; then
        echo offline
        return
    fi
    dns=$(nmcli -g IP4.DNS device show "$iface" 2>/dev/null | head -1 | cut -d'|' -f1 | tr -d ' ' || true)
    if [ -z "$dns" ]; then
        echo nodns
        return
    fi
    if ! command -v dig >/dev/null 2>&1; then
        echo nodns
        return
    fi
    ip=$(dig +short +time=2 +tries=1 @"$dns" "$PROBE_HOST" A 2>/dev/null | grep -E '^[0-9.]+$' | head -1 || true)
    if [ -z "$ip" ]; then
        echo nodns
        return
    fi
    if ! command -v curl >/dev/null 2>&1; then
        echo offline
        return
    fi
    out=$(curl -s -m 6 --resolve "$PROBE_HOST:80:$ip" -o /dev/null \
        -w '%{http_code} %{redirect_url}' "http://$PROBE_HOST/generate_204" 2>/dev/null || true)
    code=${out%% *}
    url=${out#* }
    if [ "$url" = "$out" ]; then
        url=""
    fi
    case "$code" in
    204) echo online ;;
    000 | "")
        # No answer at all. A CGNAT answer for a Google name is a hijacked DNS,
        # i.e. a portal whose replies Tailscale is dropping.
        if is_cgnat "$ip"; then
            echo "portal http://neverssl.com"
        else
            echo offline
        fi
        ;;
    *)
        # Anything but 204 means something in the middle answered for Google.
        echo "portal ${url:-http://neverssl.com}"
        ;;
    esac
}

case "${1:-}" in
--install)
    need_root
    user="${SUDO_USER:-}"
    if [ -z "$user" ]; then
        echo "run via sudo from your user, not as root directly" >&2
        exit 1
    fi
    if ! command -v dig >/dev/null 2>&1; then
        echo "warning: dig not found (install bind/dnsutils) — the probe needs it" >&2
    fi
    install -o root -g root -m 0755 "${BASH_SOURCE[0]}" "$DEST"
    tmp="$(mktemp)"
    trap 'rm -f "$tmp"' EXIT
    echo "$user ALL=(root) NOPASSWD: $DEST prepare *, $DEST restore *" > "$tmp"
    visudo -cf "$tmp" >/dev/null
    install -o root -g root -m 0440 "$tmp" "$SUDOERS"
    rm -f "$tmp"
    trap - EXIT
    echo "installed (user: $user)"
    ;;
--remove)
    need_root
    rm -f "$DEST" "$SUDOERS"
    echo "removed"
    ;;
--status)
    if [ -x "$DEST" ]; then
        echo "helper: $DEST"
    else
        echo "helper: missing"
    fi
    if [ -e "$SUDOERS" ]; then
        echo "sudoers: $SUDOERS"
    else
        echo "sudoers: missing"
    fi
    if command -v dig >/dev/null 2>&1; then
        echo "dig: ok"
    else
        echo "dig: missing"
    fi
    iface=$(wifi_iface)
    echo "wifi: ${iface:-none}   probe: $(probe "$iface")"
    ;;
probe)
    probe "${2:-}"
    ;;
prepare)
    need_root
    check_iface "${2:-}"
    if ! command -v resolvectl >/dev/null 2>&1; then
        echo "resolvectl not found" >&2
        exit 1
    fi
    # Only this link: the DHCP resolver in clear text, and make it the route
    # for every name. The global DoT policy stays as it is for other links.
    resolvectl dnsovertls "$2" no
    resolvectl domain "$2" '~.'
    ;;
restore)
    need_root
    check_iface "${2:-}"
    if ! command -v resolvectl >/dev/null 2>&1; then
        echo "resolvectl not found" >&2
        exit 1
    fi
    # `revert` also wipes the DNS servers NetworkManager pushed to the link;
    # reapply makes NM push them again (without the overrides).
    resolvectl revert "$2"
    if command -v nmcli >/dev/null 2>&1; then
        nmcli device reapply "$2" >/dev/null 2>&1 || true
    fi
    ;;
*)
    echo "usage: lume-captive prepare|restore <iface> | probe [iface]  |  --install | --remove | --status" >&2
    exit 2
    ;;
esac
