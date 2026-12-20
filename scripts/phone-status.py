#!/usr/bin/env python3
"""Read an Android phone's state over Lume Connect or SSH, and flip its radios (stdlib only).

When Lume Connect (`lumed`, `$XDG_RUNTIME_DIR/lume-connect.sock`) is running and knows the
target device, status reads and radio toggles go directly over its local Unix socket.

Otherwise, this script falls back to Termux's sshd (port 8022 by default) and Shizuku;
`rish` (Shizuku's shell, uid 2000) reads and writes the system settings. One run = at most
ONE ssh command, which runs ONE rish session that prints every value as `key=value` lines.
A master connection (ControlMaster/ControlPersist) is kept between runs, so a read costs
the rish start (~2.5 s on the phone) and no new handshake.

Before any ssh, an optional path resolver (PHONE_RESOLVER) may pick the address. Without a
resolver, `tailscale status --json` says whether the phone's node is online: an offline
node answers at once, without waiting for a connect timeout. When PHONE_HOST_KEY_ALIAS is
set, the host key is checked under that alias on every path. A run never takes longer than
HARD_TIMEOUT_S; a stuck master is closed so the next run starts clean.

Prints one JSON object and exits 0 (also when the phone is unreachable: "reachable" is
false and "error" says why). Exits 2 on bad arguments.

Usage: phone-status.py HOST [--port 8022] [--set data|wifi|airplane on|off]
"""

import json
import os
import re
import socket
import subprocess
import sys
from datetime import datetime, timezone

CONNECT_TIMEOUT_S = 5
HARD_TIMEOUT_S = 15
TAILSCALE_TIMEOUT_S = 3
RESOLVER = os.environ.get("PHONE_RESOLVER", "")
HOST_KEY_ALIAS = os.environ.get("PHONE_HOST_KEY_ALIAS", "")
# Owned by uid shell; /data/local/tmp lets others traverse, so Termux can read it.
OUT = "/data/local/tmp/lume-phone.out"

# Read on the phone, as uid shell (toybox: grep/cut exist, awk may not — parsing is here).
READ = r"""
echo apm=$(settings get global airplane_mode_on)
echo data=$(settings get global mobile_data)
echo wifi_on=$(settings get global wifi_on)
echo data_slot=$(settings get global multi_sim_data_call_slot)
echo net_type=$(getprop gsm.network.type)
echo operator=$(getprop gsm.operator.alpha)
dumpsys battery 2>/dev/null | grep -E '^  (AC powered|USB powered|Wireless powered|status|level|temperature):' | sed 's/^  /bat:/'
cmd wifi status 2>/dev/null | grep -m1 'WifiInfo:' | cut -c1-400 | sed 's/^/wifiinfo=/'
dumpsys telephony.registry 2>/dev/null | grep -m1 'mSignalStrength=' | cut -c1-600 | sed 's/^ */cell=/'
"""

# Writes. The ones that can cut this very link (airplane on, Wi-Fi off) are detached with a
# short delay, so the ssh session returns before the radio goes down; the rest run inline
# and the read after them already shows the new state.
WRITES = {
    ("data", "on"): "svc data enable",
    ("data", "off"): "svc data disable",
    ("wifi", "on"): "svc wifi enable",
    ("wifi", "off"): None,
    ("airplane", "on"): None,
    ("airplane", "off"): "cmd connectivity airplane-mode disable",
}
DETACHED = {
    ("wifi", "off"): "svc wifi disable",
    ("airplane", "on"): "cmd connectivity airplane-mode enable",
}


def ssh_args(host: str, port: int) -> list[str]:
    if not host or host.startswith("-"):
        raise ValueError("invalid host")
    runtime = os.environ.get("XDG_RUNTIME_DIR") or "/tmp"
    args = [
        "ssh", "-p", str(port),
        "-o", "BatchMode=yes",
        "-o", f"ConnectTimeout={CONNECT_TIMEOUT_S}",
        "-o", "ServerAliveInterval=5",
        "-o", "ServerAliveCountMax=2",
        "-o", "ControlMaster=auto",
        # Short path: unix sockets cap at 108 bytes.
        "-o", f"ControlPath={runtime}/lume-phone-%C",
        "-o", "ControlPersist=180",
        "-o", "LogLevel=ERROR",
    ]
    if HOST_KEY_ALIAS:
        args.extend(["-o", f"HostKeyAlias={HOST_KEY_ALIAS}"])
    args.extend(["--", host])
    return args


def resolve_path() -> dict | None:
    """{"ip", "via"} from PHONE_RESOLVER, or None (unconfigured, or no path answers)."""
    if not RESOLVER or not os.access(RESOLVER, os.X_OK):
        return None
    try:
        out = subprocess.run([RESOLVER, "--json"], capture_output=True, text=True,
                             timeout=8, check=False).stdout
        r = json.loads(out or "null")
    except (OSError, subprocess.TimeoutExpired, ValueError):
        return None
    if not isinstance(r, dict):
        return None
    ip = r.get("ip")
    if not isinstance(ip, str) or not ip or ip.startswith("-"):
        return None
    return r


def tailscale_peer(host: str) -> dict | None:
    """The phone's node as tailscaled sees it, or None when it is not a tailnet peer."""
    try:
        out = subprocess.run(["tailscale", "status", "--json"], capture_output=True,
                             timeout=TAILSCALE_TIMEOUT_S, check=False).stdout
        status = json.loads(out)
    except (OSError, subprocess.TimeoutExpired, ValueError):
        return None
    want = host.lower().rstrip(".")
    for peer in (status.get("Peer") or {}).values():
        names = [(peer.get("DNSName") or "").lower().rstrip(".")]
        names.append(names[0].split(".")[0])
        if want in peer.get("TailscaleIPs", []) or want in names:
            last = peer.get("LastSeen") or ""
            return {
                "online": peer.get("Online") is True,
                "direct": bool(peer.get("CurAddr")),
                "curAddr": peer.get("CurAddr") or "",
                "relay": peer.get("Relay") or "",
                "lastSeen": "" if last.startswith("0001-") else last,
                "name": peer.get("HostName") or "",
            }
    return None


def parse(text: str) -> dict:
    kv, bat = {}, {}
    for line in text.splitlines():
        if line.startswith("bat:"):
            key, _, val = line[4:].partition(":")
            bat[key.strip()] = val.strip()
        elif "=" in line:
            key, _, val = line.partition("=")
            kv[key] = val.strip()

    def num(v, default=-1):
        try:
            return int(v)
        except (TypeError, ValueError):
            return default

    plugged = ("AC" if bat.get("AC powered") == "true" else
               "USB" if bat.get("USB powered") == "true" else
               "Wireless" if bat.get("Wireless powered") == "true" else "")
    temp = num(bat.get("temperature"), None)
    # BatteryManager status: 2 charging, 5 full.
    status = num(bat.get("status"))

    wifi_on = num(kv.get("wifi_on"), 0)  # 1 on, 2 on while airplane mode is on
    info = kv.get("wifiinfo", "")
    ssid = re.search(r'SSID: "([^"]*)"', info)
    rssi = re.search(r"RSSI: (-?\d+)", info)
    supplicant = re.search(r"Supplicant state: (\w+)", info)
    wifi_connected = bool(ssid) and (supplicant.group(1) == "COMPLETED" if supplicant else True)

    cell = kv.get("cell", "")
    levels = [int(x) for x in re.findall(r"\blevel=(\d)", cell)]
    slot = max(0, num(kv.get("data_slot"), 0))
    types = kv.get("net_type", "").split(",")
    ops = kv.get("operator", "").split(",")
    pick = lambda arr: (arr[slot] if slot < len(arr) else (arr[0] if arr else "")).strip()
    net_type = pick(types)
    return {
        "airplane": kv.get("apm") == "1",
        "mobileData": kv.get("data") == "1",
        "battery": {
            "level": num(bat.get("level")),
            "charging": status == 2,
            "full": status == 5,
            "plugged": plugged,
            "temp": temp / 10 if temp is not None else None,
        },
        "wifi": {
            "on": wifi_on in (1, 2),
            "connected": wifi_on in (1, 2) and wifi_connected,
            "ssid": ssid.group(1) if ssid and wifi_connected else "",
            "rssi": int(rssi.group(1)) if rssi and wifi_connected else None,
        },
        "cell": {
            "level": max(levels) if levels else -1,
            "type": "" if net_type in ("Unknown", "") else net_type,
            "operator": pick(ops),
        },
    }


def _lume_rpc(payload: dict, timeout: float = 10.0) -> dict | None:
    sock_path = os.environ.get("LUME_SOCKET") or os.path.join(
        os.environ.get("XDG_RUNTIME_DIR") or "/tmp", "lume-connect.sock"
    )
    if not os.path.exists(sock_path):
        return None
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
            s.settimeout(timeout)
            s.connect(sock_path)
            s.sendall((json.dumps(payload) + "\n").encode("utf-8"))
            buf = b""
            while not buf.endswith(b"\n"):
                chunk = s.recv(65536)
                if not chunk:
                    break
                buf += chunk
        return json.loads(buf.decode("utf-8", "replace"))
    except (OSError, ValueError):
        return None


def _lume_device_id(host: str) -> str | None:
    explicit = os.environ.get("LUME_DEVICE_ID", "").strip()
    if explicit:
        return explicit
    status_resp = _lume_rpc({"cmd": "status"}, timeout=1.0)
    if not status_resp or not status_resp.get("ok"):
        return None
    data = status_resp.get("data") or {}
    local_id = str(data.get("device_id") or "").lower()
    candidates = {host.lower().strip()}
    if HOST_KEY_ALIAS:
        candidates.add(HOST_KEY_ALIAS.lower().strip())
    for peer in data.get("online") or []:
        if not isinstance(peer, dict):
            continue
        pid = str(peer.get("device_id") or peer.get("id") or "").strip()
        if not pid or pid.lower() == local_id:
            continue
        names = {pid.lower(), str(peer.get("name") or "").lower().strip()}
        if candidates & names:
            return pid
    return None


def _run_via_lume(host: str, action: tuple[str, str] | None) -> dict | None:
    dev = _lume_device_id(host)
    if not dev:
        return None
    if action:
        radio, val = action
        set_resp = _lume_rpc({"cmd": "radio_set", "device": dev, "radio": radio, "enabled": val == "on"})
        if not set_resp or not set_resp.get("ok"):
            return None
    resp = _lume_rpc({"cmd": "phone_status", "device": dev})
    if not resp or not resp.get("ok"):
        return None
    st = (resp.get("data") or {}).get("status")
    if not isinstance(st, dict):
        return None
    bat = st.get("battery") or {}
    wifi = st.get("wifi") or {}
    cell = st.get("cell") or {}
    out = {
        "reachable": True,
        "error": "",
        "at": datetime.now(timezone.utc).isoformat(),
        "tailscale": tailscale_peer(host),
        "link": "lume",
        "airplane": bool(st.get("airplane")),
        "mobileData": bool(st.get("mobile_data")),
        "battery": {
            "level": bat.get("level", -1),
            "charging": bool(bat.get("charging")),
            "full": bool(bat.get("full")),
            "plugged": bat.get("plugged", ""),
            "temp": round(bat["temp_c"], 1) if bat.get("temp_c") is not None else None,
        },
        "wifi": {
            "on": bool(wifi.get("on")),
            "connected": bool(wifi.get("connected")),
            "ssid": wifi.get("ssid", ""),
            "rssi": wifi.get("rssi"),
        },
        "cell": {
            "level": cell.get("level", -1),
            "type": cell.get("net_type", ""),
            "operator": cell.get("operator", ""),
        },
    }
    if action == ("airplane", "on"):
        out["airplane"] = True
    elif action == ("wifi", "off"):
        out["wifi"] = {"on": False, "connected": False, "ssid": "", "rssi": None}
    return out


def run(host: str, port: int, action: tuple[str, str] | None) -> dict:
    lume_res = _run_via_lume(host, action)
    if lume_res is not None:
        return lume_res

    result: dict = {"reachable": False, "error": "", "at": datetime.now(timezone.utc).isoformat()}
    peer = tailscale_peer(host)
    result["tailscale"] = peer
    result["link"] = "tailscale"
    path = resolve_path()
    if path:
        host, result["link"] = path["ip"], path["via"]
    elif peer is not None and not peer["online"]:
        result["error"] = "offline"
        return result

    remote = ""
    if action in WRITES and WRITES[action]:
        remote += WRITES[action] + " >/dev/null 2>&1; sleep 1\n"
    remote += READ
    if action in DETACHED:
        remote += f"nohup sh -c 'sleep 2; {DETACHED[action]}' </dev/null >/dev/null 2>&1 &\n"
    # rish splits its output between stdout and stderr in chunks, so the values go to a
    # file the Termux side then prints. The nonce proves the file is from THIS run: when
    # rish fails, cat prints the previous one.
    nonce = os.urandom(6).hex()
    script = f"( echo nonce={nonce}\n{remote}\n) >{OUT} 2>/dev/null </dev/null; chmod 644 {OUT}"
    remote_cmd = f"rish -c {_sh_quote(script)} >/dev/null 2>&1; cat {OUT}"
    try:
        args = ssh_args(host, port) + [remote_cmd]
        proc = subprocess.run(args, capture_output=True, timeout=HARD_TIMEOUT_S, check=False)
    except subprocess.TimeoutExpired:
        try:
            subprocess.run(ssh_args(host, port)[:-2] + ["-O", "exit", "--", host],
                           capture_output=True, timeout=3, check=False)
        except (OSError, subprocess.TimeoutExpired, ValueError):
            pass
        result["error"] = "timeout"
        return result
    except (OSError, ValueError) as e:
        result["error"] = "ssh"
        result["detail"] = str(e)[:200]
        return result
    text = proc.stdout.decode("utf-8", "replace")
    if proc.returncode == 255:
        result["error"] = "ssh"
        result["detail"] = proc.stderr.decode("utf-8", "replace").strip()[:200]
        return result
    if f"nonce={nonce}" not in text:
        # sshd answered but rish did not: Shizuku is stopped.
        result["error"] = "shizuku"
        result["detail"] = proc.stderr.decode("utf-8", "replace").strip()[:200]
        return result
    result.update(parse(text))
    result["reachable"] = True
    # The detached write lands after this read: report the state it is about to set.
    if action == ("airplane", "on"):
        result["airplane"] = True
    elif action == ("wifi", "off"):
        result["wifi"] = {"on": False, "connected": False, "ssid": "", "rssi": None}
    return result


def _sh_quote(s: str) -> str:
    return "'" + s.replace("'", "'\\''") + "'"


def main(argv: list[str]) -> int:
    if not argv or argv[0].startswith("-"):
        print(__doc__, file=sys.stderr)
        return 2
    host, port, action = argv[0], 8022, None
    rest = argv[1:]
    while rest:
        flag = rest.pop(0)
        if flag == "--port" and rest:
            try:
                port = int(rest.pop(0))
            except ValueError:
                print("invalid --port value", file=sys.stderr)
                return 2
        elif flag == "--set" and len(rest) >= 2:
            action = (rest.pop(0), rest.pop(0))
            if action not in WRITES:
                print(f"unknown action: {' '.join(action)}", file=sys.stderr)
                return 2
        else:
            print(__doc__, file=sys.stderr)
            return 2
    print(json.dumps(run(host, port, action)))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
