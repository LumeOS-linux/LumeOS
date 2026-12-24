"""What a page that is not of the bench saw: clicks, texts, scrolls. A real site tells the bench nothing, so this looks through the
debugging port of the browser, in a world of its own beside the page: it reads and listens, and never clicks, types or changes
anything. The Dive does not know of it, and no model gets anything from it.
"""
import base64, contextlib, json, os, socket, struct, threading, time, urllib.parse, urllib.request

WORLD = "bench"
LISTEN = r"""(() => { if (globalThis.benchOn) return; globalThis.benchOn = true;
const tell = (kind, data) => { try { benchSaw(JSON.stringify({kind, at: Date.now() / 1000, ...data})) } catch {} };
const cut = (s, n) => (s || '').replace(/\s+/g, ' ').trim().slice(0, n);
const name = e => cut(e.getAttribute?.('aria-label') || e.innerText || e.alt || e.title || e.value || e.querySelector?.('img')?.alt, 80);
addEventListener('pointerdown', e => {
  const t = e.composedPath()[0], c = t.closest?.('button,a,input,textarea,select,label,[role=button],[role=checkbox],[contenteditable=true],[onclick]');
  tell('down', {x: Math.round(e.clientX), y: Math.round(e.clientY), button: e.button, real: e.isTrusted, control: !!c, tag: (c || t).tagName, name: name(c || t),
    near: cut((c || t).parentElement?.innerText, 120), link: c?.tagName == 'A' ? c.href : ''});
}, true);
let typed = 0, scrolled = 0, wait1, wait2;
addEventListener('input', e => { typed++; clearTimeout(wait1); const t = e.composedPath()[0]; wait1 = setTimeout(() => { tell('text', {changes: typed, length: (t.value ?? t.innerText ?? '').length}); typed = 0 }, 200) }, true);
const y = () => Math.round(scrollY);
addEventListener('scroll', e => { if (performance.now() - scrolled < 200) { clearTimeout(wait2); wait2 = setTimeout(() => tell('scroll', {y: y()}), 210); return } scrolled = performance.now(); tell('scroll', {y: y()}) }, true);
tell('page', {url: location.href, title: document.title});
})()"""
SEEN = """JSON.stringify({url: location.href, title: document.title, ready: document.readyState, y: Math.round(scrollY),
  bottom: Math.round(document.documentElement.scrollHeight - innerHeight), text: (document.body?.innerText || '').slice(0, 20000),
  frames: [...document.querySelectorAll('iframe')].map(f => f.src).slice(0, 20)})"""


class Eyes:
    def __init__(self, arena):
        self.events, self.answers, self.n, self.world, self.lost = [], {}, 0, None, False
        tab = arena.tabs()[0]
        way = urllib.parse.urlsplit(tab["webSocketDebuggerUrl"])
        self.s = socket.create_connection((way.hostname, way.port), 5)
        self.s.sendall((f"GET {way.path} HTTP/1.1\r\nHost: {way.netloc}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                        f"Sec-WebSocket-Key: {base64.b64encode(os.urandom(16)).decode()}\r\nSec-WebSocket-Version: 13\r\n\r\n").encode())
        self.r = self.s.makefile("rb")
        if b" 101 " not in self.r.readline():
            raise RuntimeError("the browser did not let the bench look")
        while self.r.readline().strip():
            pass
        self.s.settimeout(None)
        self.lock = threading.Lock()
        threading.Thread(target=self.loop, daemon=True).start()
        self.ask("Page.enable")
        self.ask("Runtime.enable")
        self.ask("Page.addScriptToEvaluateOnNewDocument", source=LISTEN, worldName=WORLD)
        self.top = self.ask("Page.getFrameTree")["frameTree"]["frame"]["id"]
        self.world = self.ask("Page.createIsolatedWorld", frameId=self.top, worldName=WORLD)["executionContextId"]
        self.ask("Runtime.addBinding", name="benchSaw", executionContextName=WORLD)
        self.ask("Runtime.evaluate", expression=LISTEN, contextId=self.world)

    def send(self, words, kind=1):
        data, mask = words, os.urandom(4)
        size = bytes([0x80 | len(data)]) if len(data) < 126 else bytes([0x80 | 126]) + struct.pack(">H", len(data)) if len(data) < 65536 else bytes([0x80 | 127]) + struct.pack(">Q", len(data))
        with self.lock:
            self.s.sendall(bytes([0x80 | kind]) + size + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

    def loop(self):
        whole = b""
        with contextlib.suppress(OSError, ValueError, IndexError, struct.error):
            while True:
                first, size = self.r.read(2)
                size &= 0x7F
                size = struct.unpack(">H", self.r.read(2))[0] if size == 126 else struct.unpack(">Q", self.r.read(8))[0] if size == 127 else size
                data = self.r.read(size)
                if first & 15 == 9:
                    self.send(data, 10)
                elif first & 15 == 8:
                    break
                elif first & 15 in (0, 1, 2):
                    whole += data
                    if first & 0x80:
                        self.heard(json.loads(whole))
                        whole = b""
        self.lost = True

    def heard(self, m):
        if "id" in m:
            self.answers[m["id"]] = m
        elif m["method"] == "Runtime.bindingCalled" and m["params"]["name"] == "benchSaw":
            with contextlib.suppress(ValueError):
                self.events.append(json.loads(m["params"]["payload"]))
        elif m["method"] == "Runtime.executionContextCreated":
            c = m["params"]["context"]
            if c["name"] == WORLD and c.get("auxData", {}).get("frameId") == getattr(self, "top", None):
                self.world = c["id"]
        elif m["method"] == "Page.frameNavigated" and not m["params"]["frame"].get("parentId"):
            f = m["params"]["frame"]
            self.events.append({"kind": "went", "at": time.time(), "url": f.get("unreachableUrl") or f["url"], "failed": bool(f.get("unreachableUrl"))})

    def ask(self, method, seconds=8, **params):
        with self.lock:
            self.n += 1
            id = self.n
        self.send(json.dumps({"id": id, "method": method, "params": params}).encode())
        deadline = time.time() + seconds
        while id not in self.answers:
            if time.time() > deadline or self.lost:
                raise RuntimeError(f"the browser did not answer {method}")
            time.sleep(0.01)
        answer = self.answers.pop(id)
        if "error" in answer:
            raise RuntimeError(f"{method}: {answer['error'].get('message')}")
        return answer["result"]

    def look(self):
        """The page as it is now: address, title, words, how far down. None while it changes pages."""
        try:
            return json.loads(self.ask("Runtime.evaluate", expression=SEEN, contextId=self.world, returnByValue=True)["result"]["value"])
        except (RuntimeError, LookupError, OSError):
            return None

    def of(self, *kinds):
        return [e for e in list(self.events) if e["kind"] in kinds]
