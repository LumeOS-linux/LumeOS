#!/usr/bin/env python3
"""Mock greetd server for testing lume-greeter without switching display managers.

Speaks the greetd IPC protocol (native u32 length prefix + JSON) over a Unix
socket and records each received request as a JSON line in the log file.

  fake-greetd.py <socket> <log> [--password PW] [--info]
"""
import argparse
import json
import os
import socket
import struct

ap = argparse.ArgumentParser()
ap.add_argument("sock")
ap.add_argument("log")
ap.add_argument("--password", default="test")
ap.add_argument("--info", action="store_true")
a = ap.parse_args()

if os.path.exists(a.sock):
    os.unlink(a.sock)
srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(a.sock)
srv.listen(4)
log = open(a.log, "a", buffering=1)


def recv(c):
    h = c.recv(4, socket.MSG_WAITALL)
    if len(h) < 4:
        return None
    (n,) = struct.unpack("=I", h)
    return json.loads(c.recv(n, socket.MSG_WAITALL))


def send(c, obj):
    b = json.dumps(obj).encode()
    c.sendall(struct.pack("=I", len(b)) + b)


def auth(kind, msg):
    return {"type": "auth_message", "auth_message_type": kind, "auth_message": msg}


while True:
    c, _ = srv.accept()
    step = None  # None | "info" | "password" | "ready"
    while True:
        req = recv(c)
        if req is None:
            break
        log.write(json.dumps(req) + "\n")
        t = req.get("type")
        if t == "create_session":
            if step is not None:
                send(c, {"type": "error", "error_type": "error", "description": "a session is already being configured"})
            elif a.info:
                step = "info"
                send(c, auth("info", "Informational PAM message"))
            else:
                step = "password"
                send(c, auth("secret", "Password: "))
        elif t == "post_auth_message_response":
            if step == "info":
                step = "password"
                send(c, auth("secret", "Password: "))
            elif step == "password" and req.get("response") == a.password:
                step = "ready"
                send(c, {"type": "success"})
            else:
                step = None
                send(c, {"type": "error", "error_type": "auth_error", "description": "pam_authenticate: AUTH_ERR"})
        elif t == "start_session":
            if step == "ready":
                send(c, {"type": "success"})
            else:
                send(c, {"type": "error", "error_type": "error", "description": "session not ready"})
        elif t == "cancel_session":
            step = None
            send(c, {"type": "success"})
        else:
            send(c, {"type": "error", "error_type": "error", "description": "unknown request"})
    c.close()
