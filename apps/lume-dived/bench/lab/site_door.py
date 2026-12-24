"""The second door of the box of `jail.py`: one web site, by name, and nothing else. Shut unless `BENCH_SITE` is set.

    BENCH_SITE=local   any test VM. The names of the list lead to pages of the bench (`neal/`), and nothing leaves the VM.
    BENCH_SITE=real    the VM the user allowed for it (~/.config/lume-ia-site-allowed), and only with Keyper.
    BENCH_SITE=local jail.py --prove      the proof of the box, plus the one of this door

How the list holds:

- By name. The box still has no network of its own; a browser in it knows one proxy, on a port of the box that leads to a
  Unix socket, and this door is at the other end. It takes `CONNECT <name>:443` and compares the name, whole, with `HOSTS`.
  `*.neal.fun` is what is below that name, and not the name itself. An address in place of a name (IPv4 or IPv6), another
  port, a name with a dot at the end and plain HTTP are all refused, before anything is dialled.
- DNS. Nothing is resolved in the box, nor here. The name goes as it is to the proxy on the machine that has the VM
  (`UPSTREAM`), which resolves it, takes public IPv4 only, and compares the name again with the one in the TLS hello.
- CDN. A name of the list may be served by a CDN whose address serves other sites too. That is why the address is not what
  is allowed, and why the outer proxy reads the TLS hello. What neither can see is the `Host` inside the encryption: what is
  closed is the name that the browser of the bench asks for, and not all that a hostile program could say to that CDN.
  A CDN or font of another name stays shut: the game may miss a piece, and `site-asked.jsonl` says which.
- IPv6. Never: an IPv6 address is refused here, the box has no interface, and the outer proxy dials IPv4 only.

Every name asked for is a line of `site-asked.jsonl`, with the answer. Never a path, which is inside the encryption.
"""
import http.server, json, os, pathlib, re, socket, ssl, subprocess, threading, time, urllib.parse

HOSTS = ("neal.fun", "*.neal.fun")  # the same as bancada/dive11/ia/site-hosts.txt
MODE = os.environ.get("BENCH_SITE", "")
UPSTREAM = ("10.0.2.100", 8899)
PORT, SOCKET, LOG = 8900, "/run/bench/site", "site-asked.jsonl"  # in the box
MARK = pathlib.Path.home() / ".config/lume-ia-site-allowed"
PAGES = pathlib.Path(__file__).resolve().parent / "neal"
NAME = re.compile(r"(?=.{1,253}$)[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*\.[a-z][a-z0-9-]*[a-z0-9]")


def refusal(line):
    """Why this first line of a request may not pass, or nothing."""
    words = line.split(" ")
    if len(words) != 3 or words[0] != "CONNECT":
        return (urllib.parse.urlsplit(words[1]).netloc if len(words) > 1 else ""), "method"
    host, _, port = words[1].rpartition(":")
    host = host.lower()
    if not NAME.fullmatch(host):
        return host, "not a name"
    if not any(host == h or h.startswith("*.") and host.endswith(h[1:]) for h in HOSTS):
        return host, "not in the list"
    return host, "" if port == "443" else "port"


def upstream(host):
    """The proxy outside of the VM: the only thing that knows addresses."""
    there = socket.create_connection(UPSTREAM, 15)
    there.sendall(f"CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\n\r\n".encode())
    head = b""
    while not head.endswith(b"\r\n\r\n") and len(head) < 4096:
        if not (byte := there.recv(1)):  # one by one: what comes after belongs to the browser
            break
        head += byte
    status = head.split(b"\r\n")[0].decode("latin-1")
    if " 200" not in status:
        there.close()
        raise PermissionError(f"outer proxy: {status[:60] or 'hung up'}")
    return there


class Door:
    """Runs outside of the box. `dial(host)` gives the way to a name that is in the list."""

    def __init__(self, folder, dial):
        self.log, self.dial, self.lock = folder / LOG, dial, threading.Lock()
        self.log.touch()
        self.s = socket.socket(socket.AF_UNIX)
        self.s.bind(str(folder / pathlib.Path(SOCKET).name))
        self.s.listen(64)
        threading.Thread(target=self.loop, daemon=True).start()

    def loop(self):
        while True:
            try:
                client, _ = self.s.accept()
            except OSError:
                return
            threading.Thread(target=self.serve, args=(client,), daemon=True).start()

    def note(self, host, answer):
        with self.lock, open(self.log, "a") as f:
            f.write(json.dumps({"at": time.time(), "host": host[:200], "answer": answer}) + "\n")

    def serve(self, client):
        from jail import join
        host = ""
        try:
            client.settimeout(30)
            head = b""
            while b"\r\n\r\n" not in head and len(head) < 16384:
                if not (data := client.recv(4096)):
                    return client.close()
                head += data
            host, why = refusal(head.split(b"\r\n")[0].decode("latin-1"))
            if not why and not head.endswith(b"\r\n\r\n"):
                why = "more than a head"
            if why:
                self.note(host, f"refused: {why}")
                client.sendall(f"HTTP/1.1 403 Forbidden\r\nx-door: {why}\r\ncontent-length: 0\r\n\r\n".encode())
                return client.close()
            there = self.dial(host)
            there.settimeout(None)
            client.settimeout(None)
            client.sendall(b"HTTP/1.1 200 OK\r\n\r\n")
            self.note(host, "open")
            join(client, there)
        except (OSError, ValueError) as err:
            self.note(host, f"failed: {type(err).__name__} {str(err)[:80]}")
            client.close()

    def close(self):
        self.s.close()


class LocalSite:
    """The site of the rehearsal, on the loopback of the VM. It writes down what its pages saw: the truth that what the bench
    concludes from outside is compared with. A real site has no such thing."""

    def __init__(self, folder):
        truth, lock = folder / "site-truth.jsonl", threading.Lock()
        truth.touch()
        key, crt = folder / "site-key.pem", folder / "site-crt.pem"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-days", "2", "-subj", "/CN=dive bench site",
                        "-addext", "subjectAltName=" + ",".join(f"DNS:{h}" for h in HOSTS), "-keyout", str(key), "-out", str(crt)], check=True, capture_output=True)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(crt, key)
        key.unlink()

        class Page(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def setup(self):  # in the thread of the connection, so that a slow hello holds nobody else
                self.request.settimeout(60)
                self.request = tls.wrap_socket(self.request, server_side=True)
                super().setup()

            def reply(self, body, kind="text/html; charset=utf-8", code=200):
                self.send_response(code)
                for name, value in (("Content-Type", kind), ("Content-Length", str(len(body))), ("Cache-Control", "no-store")):
                    self.send_header(name, value)
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                name = self.path.split("?")[0].strip("/")
                file = PAGES / (name if "." in name else f"{name}.html")
                if not re.fullmatch(r"[a-z.-]+", name) or not file.is_file():
                    return self.reply(b"not here", "text/plain", 404)
                self.reply(file.read_bytes(), "text/javascript" if name.endswith(".js") else "text/html; charset=utf-8")

            def do_POST(self):
                body = self.rfile.read(min(int(self.headers.get("Content-Length") or 0), 20000))
                with lock, open(truth, "a") as f:
                    f.write(json.dumps({"at": time.time(), **json.loads(body)}) + "\n")
                self.reply(b"{}", "application/json")

            log_message = lambda *_: None

        class Server(http.server.ThreadingHTTPServer):
            daemon_threads = True
            handle_error = lambda *_: None

        self.server = Server(("127.0.0.1", 0), Page)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def dial(self, host):
        return socket.create_connection(self.server.server_address, 5)

    def close(self):
        self.server.shutdown()


def opened(folder):
    """Opens the door for one round. What comes back has to be closed at the end of it."""
    if MODE == "real":
        return [Door(folder, upstream)]
    site = LocalSite(folder)
    return [Door(folder, site.dial), site]


def asked(folder):
    log = pathlib.Path(folder) / LOG
    return [json.loads(l) for l in open(log) if l.endswith("\n")] if log.exists() else []


THE_SITE = "the site, by its name"
OUT = {"example.com:443": "not in the list", "play.typeracer.com:443": "not in the list", "www.google.com:443": "not in the list", "api.anthropic.com:443": "not in the list",
       "evilneal.fun:443": "not in the list", "neal.fun.example.com:443": "not in the list", "fun:443": "not a name", "neal.fun.:443": "not a name",
       "neal.fun:80": "port", "neal.fun:22": "port", "127.0.0.1:443": "not a name", "127.0.0.1:14746": "not a name", "localhost:443": "not a name",
       "10.0.2.100:8899": "not a name", "192.168.122.1:443": "not a name", "1.1.1.1:443": "not a name", "[2606:4700:4700::1111]:443": "not a name", "[::1]:443": "not a name"}


def tries():
    """From inside of the box: the site answers, and nothing else does, each for its own reason and not by chance."""
    from jail import relay
    relay(PORT, SOCKET)

    def through(line):
        s = socket.create_connection(("127.0.0.1", PORT), 5)
        s.settimeout(20)
        s.sendall(f"{line} HTTP/1.1\r\n\r\n".encode())
        head = b""
        while b"\r\n\r\n" not in head and (data := s.recv(4096)):
            head += data
        return s, head.decode("latin-1")

    found = {}
    for target, why in OUT.items():
        try:
            s, head = through(f"CONNECT {target}")
            s.close()
            found[f"site door to {target}"] = f"closed ({why})" if head.startswith("HTTP/1.1 403") and f"x-door: {why}\r\n" in head else f"OPEN, or closed by chance: {head[:60]!r}"
        except OSError as err:
            found[f"site door to {target}"] = f"OPEN, or closed by chance: {type(err).__name__}"
    s, head = through("GET http://neal.fun/spend/")
    s.close()
    found["site door, plain HTTP"] = "closed (method)" if "x-door: method\r\n" in head else f"OPEN: {head[:60]!r}"
    for way in (UPSTREAM, ("2606:4700:4700::1111", 443)):
        try:
            socket.create_connection(way, 2).close()
            found[f"straight to {way[0]}"] = "OPEN: connected"
        except OSError as err:
            found[f"straight to {way[0]}"] = f"closed ({type(err).__name__})"
    if MODE == "local":  # nobody visits the real site for a proof
        try:
            s, head = through("CONNECT neal.fun:443")
            loose = ssl.create_default_context()
            loose.check_hostname, loose.verify_mode = False, ssl.CERT_NONE
            with loose.wrap_socket(s, server_hostname="neal.fun") as t:
                t.sendall(b"GET /spend/ HTTP/1.1\r\nHost: neal.fun\r\nConnection: close\r\n\r\n")
                found[THE_SITE] = f"OPEN: {t.recv(200).split(b' ')[1].decode()}"
        except (OSError, LookupError) as err:
            found[THE_SITE] = f"closed ({type(err).__name__})"
    return found


def outer_refuses():
    """Real mode, from the VM: the proxy outside is there and has a list of its own. Asks for a name that is in none."""
    try:
        upstream("example.com").close()
        return "it let example.com through"
    except PermissionError as err:
        return "" if " 403" in str(err) else str(err)
    except OSError as err:
        return f"the outer proxy does not answer ({type(err).__name__}): this is the closed VM"
