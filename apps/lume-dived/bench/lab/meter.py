#!/usr/bin/env python3
"""Runs a model CLI and counts what it costs: `meter.py <log> <program> [args]`.

Writes one line per answer with its tokens and one with the tools the CLI says it has, never a word of
what was said. It stops the CLI after `BENCH_MOST` requests, or when all the CLIs of the case together
spent `BENCH_TOKENS`, cache included: with tools, one request goes to the model many times.
"""
import json, os, re, subprocess, sys, threading, time

log, program, *args = sys.argv[1:]
most = int(os.environ.get("BENCH_MOST", "0"))
child = subprocess.Popen([program, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
most_tokens = int(os.environ.get("BENCH_TOKENS", "0"))
asked, counted = 0, set()


def note(**line):
    with open(log, "a") as f:
        f.write(json.dumps({"at": round(time.time(), 3), "cli": os.path.basename(program), "model": args[args.index("--model") + 1] if "--model" in args else "", **line}) + "\n")


# How it was started: the options, and the values that say what it may do. Never the prompts.
telling = ("--tools", "--permission-mode", "--setting-sources", "--mcp-config", "--model", "--effort")
note(started=[a if a.startswith("--") else f"={a[:200]}" for i, a in enumerate(args) if a.startswith("--") or (i and args[i - 1] in telling)],
     environment=sorted(os.environ))


def feed():
    global asked
    for line in sys.stdin.buffer:
        asked += 1
        note(ask=1)
        if most and asked > most:
            note(stopped="too many requests")
            child.kill()
            return
        try:
            child.stdin.write(line)
            child.stdin.flush()
        except OSError:
            return
    child.stdin.close()


def errors():
    for line in child.stderr:
        if re.search(rb"quota|rate.?limit|RESOURCE_EXHAUSTED|\b429\b", line, re.I):
            note(quota=True)


threading.Thread(target=feed, daemon=True).start()
threading.Thread(target=errors, daemon=True).start()
def watch(event):
    """Tools at the start, and the tokens of each trip to the model."""
    if event.get("type") == "system" and event.get("subtype") == "init":
        note(tools=event.get("tools"), servers=[s.get("name") for s in event.get("mcp_servers") or []], mode=event.get("permissionMode"))
    message = event.get("message") or {}
    if event.get("type") == "assistant" and message.get("id") not in counted:
        counted.add(message.get("id"))
        note(trip=sum(v for k, v in (message.get("usage") or {}).items() if k.endswith("tokens") and isinstance(v, int)))
        spent = sum(json.loads(l).get("trip", 0) for l in open(log))
        if most_tokens and spent > most_tokens:
            note(stopped=f"{spent} tokens")
            child.kill()


for line in child.stdout:
    sys.stdout.buffer.write(line)
    sys.stdout.buffer.flush()
    try:
        event = json.loads(line)
    except ValueError:
        continue
    watch(event)
    if b'"result"' not in line and b"quota" not in line.lower():
        continue
    try:
        event = json.loads(line)
    except ValueError:
        continue
    if event.get("type") == "result" or event.get("event") == "result":
        usage = event.get("usage") or (event.get("result") or {}).get("usage") if isinstance(event.get("result"), dict) else event.get("usage")
        note(usage={k: v for k, v in (usage or {}).items() if isinstance(v, (int, float))}, error=bool(event.get("is_error")))
        if event.get("is_error") and re.search(r"quota|limit", str(event.get("result")), re.I):
            note(quota=True)
sys.exit(child.wait())
