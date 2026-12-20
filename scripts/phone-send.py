#!/usr/bin/env python3
"""Send files to an Android device (stdlib only): Taildrop first, scp as the fallback.

Taildrop (`tailscale file cp`) needs only the device's Tailscale to be up: no Termux sshd,
no Shizuku. The file arrives as a Tailscale notification on the device. When the device's
node is offline, or Taildrop fails, the file goes by scp to SCP_DEST through the same
path and options phone-status.py uses: an optional resolver may pick an alternate IP, and
the ssh master connection is shared with the status reads. scp needs Termux's sshd.

Prints ONE JSON object and exits 0, also when nothing could be sent:
  {"ok": bool, "sent": [{"name", "via"}], "failed": [{"name", "error", "detail"}]}
`ok` is true only when every file went. `via` is "taildrop" | "scp". `error` is
"missing" (not a regular file), "offline" (no path to the device), "ssh" (scp failed),
"timeout", or "taildrop" (Taildrop failed and there was no other path).
Exits 2 on bad arguments.

Usage: phone-send.py HOST [--port 8022] [--] FILE...
"""

import importlib.util
import json
import os
import subprocess
import sys

# Shares the resolver, the tailscaled lookup and the ssh options with the status reader.
_HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location("phone_status", os.path.join(_HERE, "phone-status.py"))
status = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(status)

SCP_DEST = os.environ.get("PHONE_SEND_DEST", "/sdcard/Download/")
# Per file: at least this long, and never less than the size at MIN_RATE (a DERP relay
# can be slow; a hard cap that ignores the size would kill a big video mid-way).
MIN_TIMEOUT_S = 120
MIN_RATE = 150_000  # bytes per second


def _timeout_for(path: str) -> float:
    try:
        size = os.path.getsize(path)
    except OSError:
        size = 0
    return max(MIN_TIMEOUT_S, size / MIN_RATE)


def _tail(text: bytes) -> str:
    lines = [l for l in text.decode("utf-8", "replace").splitlines()
             # tailscale prints this on every call when client and daemon differ.
             if l.strip() and "client version" not in l]
    return " ".join(lines)[-200:]


def taildrop(host: str, path: str) -> tuple[bool, str, str]:
    """(ok, error, detail) of `tailscale file cp PATH HOST:`."""
    if not host or host.startswith("-"):
        return False, "taildrop", "invalid host"
    try:
        proc = subprocess.run(["tailscale", "file", "cp", path, f"{host}:"],
                              capture_output=True, timeout=_timeout_for(path), check=False)
    except subprocess.TimeoutExpired:
        return False, "timeout", ""
    except OSError as e:
        return False, "taildrop", str(e)[:200]
    if proc.returncode == 0:
        return True, "", ""
    return False, "taildrop", _tail(proc.stderr)


def scp(host: str, port: int, path: str) -> tuple[bool, str, str]:
    """(ok, error, detail) of scp PATH to SCP_DEST, with phone-status.py's ssh options."""
    if not host or host.startswith("-"):
        return False, "ssh", "invalid host"
    ssh = status.ssh_args(host, port)
    opts = ssh[3:-2]  # drop "ssh", "-p", PORT, "--" and the host: only the -o pairs stay
    cmd = ["scp", "-q", "-P", str(port), *opts, "--", path, f"{host}:{SCP_DEST}"]
    try:
        proc = subprocess.run(cmd, capture_output=True, timeout=_timeout_for(path), check=False)
    except subprocess.TimeoutExpired:
        return False, "timeout", ""
    except OSError as e:
        return False, "ssh", str(e)[:200]
    if proc.returncode == 0:
        return True, "", ""
    return False, "ssh", _tail(proc.stderr)


def run(host: str, port: int, files: list[str]) -> dict:
    sent, failed = [], []
    peer = status.tailscale_peer(host)
    # PHONE_NO_TAILDROP=1: skip Taildrop and go straight to scp.
    taildrop_ok = (peer is not None and peer["online"]
                   and os.environ.get("PHONE_NO_TAILDROP") != "1")
    # The ssh path is only looked up if some file needs it, and only once.
    ssh_host: str | None = None
    ssh_looked = False

    for path in files:
        name = os.path.basename(path.rstrip("/")) or path
        if not os.path.isfile(path):
            failed.append({"name": name, "error": "missing", "detail": ""})
            continue
        if taildrop_ok:
            ok, err, detail = taildrop(host, path)
            if ok:
                sent.append({"name": name, "via": "taildrop"})
                continue
        else:
            err, detail = "offline", ""
        if not ssh_looked:
            ssh_looked = True
            path_info = status.resolve_path()
            if path_info:
                ssh_host = path_info["ip"]
            elif peer is None or peer["online"]:
                # No resolver answer, but tailscaled does not rule the device out: try it.
                ssh_host = host
        if ssh_host is None:
            failed.append({"name": name, "error": err, "detail": detail})
            continue
        ok, err2, detail2 = scp(ssh_host, port, path)
        if ok:
            sent.append({"name": name, "via": "scp"})
        else:
            failed.append({"name": name, "error": err2, "detail": detail2 or detail})
    return {"ok": not failed and bool(sent), "sent": sent, "failed": failed}


def main(argv: list[str]) -> int:
    if not argv or argv[0].startswith("-"):
        print(__doc__, file=sys.stderr)
        return 2
    host, port, rest = argv[0], 8022, argv[1:]
    files: list[str] = []
    while rest:
        arg = rest.pop(0)
        if arg == "--":
            files.extend(rest)
            break
        if arg == "--port" and rest:
            try:
                port = int(rest.pop(0))
            except ValueError:
                print("invalid --port value", file=sys.stderr)
                return 2
        elif arg.startswith("-"):
            print(__doc__, file=sys.stderr)
            return 2
        else:
            files.append(arg)
    if not files:
        print(__doc__, file=sys.stderr)
        return 2
    print(json.dumps(run(host, port, files)))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
