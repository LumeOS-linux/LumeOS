# Parity check of the file matcher against the real fzf, over the live index:
#   python3 scripts/parity-fzf.py target/release/lume-launcherd
# Every query must give the same 60 paths in the same order as
#   fzf --filter=Q -i --read0 --print0 --scheme=path --tiebreak=end,length | head -z -n 60
import json, socket, subprocess, sys, time, os, random
import tempfile
B = sys.argv[1]; S = tempfile.mkdtemp(prefix="lume-parity-")
IDX = os.path.expanduser("~/.cache/lumeos/launcher-files")
paths = [p for p in open(IDX, "rb").read().decode("utf-8", "replace").split("\0") if p]
random.seed(23)
qs = ["relatório", "RELAT", "Relatorio PDF", "'keybinds", "^Documents md$", "!node relat", "pdf | xlsx relat", "lua$", "^.config hypr",
      "'config 'hypr lua$", "!Documents conf", "ção", "deploy service v3", "a b", "x1", "qml launcher popouts", "$", "^", "'", "!", "| a", "a |", "ab | cd ef"]
nonascii = [p for p in paths if not p.isascii()]
for p in random.sample(nonascii, min(40, len(nonascii))):
    base = p.rstrip("/").split("/")[-1]
    qs.append(base[:6].lower()); qs.append(base[:5])
for p in random.sample(paths, 150):
    base = p.rstrip("/").split("/")[-1]
    k = random.choice([2, 3, 5, 7])
    qs.append(base[:k]); qs.append("".join(random.sample(base, min(len(base), 3))))
    parts = p.split("/")
    if len(parts) > 2: qs.append(parts[random.randrange(len(parts)-1)][:3] + " " + base[:3])
qs = [q for q in dict.fromkeys(qs) if q.strip()]
sock = S + "/test.sock"
if os.path.exists(sock): os.remove(sock)
d = subprocess.Popen([B, "serve", "--socket", sock], stderr=subprocess.DEVNULL)
for _ in range(100):
    if os.path.exists(sock): break
    time.sleep(0.05)
c = socket.socket(socket.AF_UNIX); c.connect(sock); f = c.makefile("rw")
def ask(o):
    f.write(json.dumps(o) + "\n"); f.flush(); return json.loads(f.readline())
same = 0; bad = []; n = 0
for i, q in enumerate(qs):
    out = subprocess.run("fzf --filter=\"$Q\" -i --read0 --print0 --scheme=path --tiebreak=end,length < \"$I\" | head -z -n 60",
                         shell=True, capture_output=True, env=dict(os.environ, Q=q, I=IDX)).stdout
    want = [p for p in out.decode("utf-8", "replace").split("\0") if p]
    got = ask({"id": i, "op": "fuzzy", "q": q})["paths"]
    n += 1
    if want == got: same += 1
    else: bad.append((q, len(want), len(got), next((k for k in range(min(len(want), len(got))) if want[k] != got[k]), -1), want[:2], got[:2]))
print("consultas:", n, "| os 60 resultados identicos e na mesma ordem:", same, "| diferentes:", len(bad))
for b in bad[:14]: print("  ", b)
d.terminate()
