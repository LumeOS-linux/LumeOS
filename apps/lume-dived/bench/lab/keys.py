"""A keyboard and a mouse of the bench on the outer desktop, for what only the user may do (Esc twice, the answer to a question of the Dive).

It stays plugged in from the start and has a whole layout. `wtype` plugs a new one in at each call, with a
layout made of the asked keys only, and what the nested lume-comp sees of the first key is not reliable.
"""
import ctypes, os, socket, struct, tempfile, time

ESC, SHIFT, ENTER = 1, 42, 28  # evdev codes
LETTERS = {c: code for first, row in ((2, "1234567890"), (16, "qwertyuiop"), (30, "asdfghjkl"), (44, "zxcvbnm,.")) for code, c in enumerate(row, first)} | {" ": 57, "-": 12, "=": 13, "/": 53, "'": 40, ";": 39, "\\": 43}
ABOVE = {"#": "3", "!": "1", "~": "`", "?": "/", ":": ";"}  # with shift
LETTERS["`"] = 41
CTRL = 29


class Rules(ctypes.Structure):
    _fields_ = [(name, ctypes.c_char_p) for name in ("rules", "model", "layout", "variant", "options")]


def layout_text(layout="us"):
    lib = ctypes.CDLL("libxkbcommon.so.0")
    lib.xkb_context_new.restype = lib.xkb_keymap_new_from_names.restype = lib.xkb_keymap_get_as_string.restype = ctypes.c_void_p
    lib.xkb_keymap_new_from_names.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int]
    lib.xkb_keymap_get_as_string.argtypes = [ctypes.c_void_p, ctypes.c_int]
    keymap = lib.xkb_keymap_new_from_names(lib.xkb_context_new(0), ctypes.byref(Rules(layout=layout.encode())), 0)
    return ctypes.string_at(lib.xkb_keymap_get_as_string(keymap, 1)) + b"\0"


class Device:
    REGISTRY, SYNC, SEAT, MANAGER, IT = 2, 3, 4, 5, 6
    manager = ""

    def __init__(self, path):
        self.s = socket.socket(socket.AF_UNIX)
        self.s.settimeout(5)
        self.s.connect(str(path))
        self.send(1, 1, struct.pack("=I", self.REGISTRY))
        names = {}
        for sender, _, body in self.sync():
            if sender == self.REGISTRY:
                size = struct.unpack_from("=I", body, 4)[0]
                names[body[8:8 + size - 1].decode()] = struct.unpack_from("=I", body)[0]
        for interface, id in (("wl_seat", self.SEAT), (self.manager, self.MANAGER)):
            word = interface.encode() + b"\0"
            self.send(self.REGISTRY, 0, struct.pack("=II", names[interface], len(word)) + word.ljust(-(-len(word) // 4) * 4, b"\0") + struct.pack("=II", 1, id))
        self.send(self.MANAGER, 0, struct.pack("=II", self.SEAT, self.IT))

    def send(self, id, op, body=b"", fd=None):
        data = struct.pack("=IHH", id, op, 8 + len(body)) + body
        socket.send_fds(self.s, [data], [fd]) if fd is not None else self.s.sendall(data)

    def sync(self):
        """Waits until the desktop took everything sent so far. Its messages, or its complaint."""
        self.send(1, 0, struct.pack("=I", self.SYNC))
        out = []
        while True:
            head = self.read(8)
            sender, op, size = struct.unpack("=IHH", head)
            body = self.read(size - 8)
            if (sender, op) == (1, 0):
                raise RuntimeError(f"virtual keyboard: {body!r}")
            if (sender, op) == (1, 1):  # the number of the sync is free again
                return out
            out.append((sender, op, body))

    def read(self, size):
        data = b""
        while len(data) < size:
            if not (more := self.s.recv(size - len(data))):
                raise RuntimeError("the outer desktop closed the keyboard")
            data += more
        return data


now = lambda: int(time.monotonic() * 1000) & 0xffffffff


class Keyboard(Device):
    manager = "zwp_virtual_keyboard_manager_v1"

    def __init__(self, path):
        super().__init__(path)
        text = layout_text()
        with tempfile.TemporaryFile() as file:
            file.write(text)
            file.flush()
            self.send(self.IT, 0, struct.pack("=II", 1, len(text)), file.fileno())
        self.tap(SHIFT)  # the desktop takes the layout with the first key

    def tap(self, key, held=0.03):
        """Presses and lets go. When it was pressed."""
        self.send(self.IT, 1, struct.pack("=III", now(), key, 1))
        self.sync()
        at = time.time()
        time.sleep(held)
        self.send(self.IT, 1, struct.pack("=III", now(), key, 0))
        self.sync()
        return at

    def combo(self, *names):
        """ctrl, shift and one more key, as a hand presses them. This protocol has the modifiers told apart from the keys."""
        held = [n for n in names if n in ("ctrl", "shift")]
        last = {"delete": 111, "backspace": 14, "down": 108, "left": 105, "up": 103, "f2": 60, "end": 107, "home": 102, "return": ENTER, "enter": ENTER, "tab": 15, "escape": ESC}.get(names[-1].lower()) or LETTERS[names[-1].lower()]
        for n in held:  # the key itself, for the nested lume-comp, and what it means, for the outer desktop
            self.send(self.IT, 1, struct.pack("=III", now(), {"ctrl": CTRL, "shift": SHIFT}[n], 1))
        self.send(self.IT, 2, struct.pack("=IIII", sum({"shift": 1, "ctrl": 4}[n] for n in held), 0, 0, 0))
        self.sync()
        time.sleep(0.02)
        self.tap(last)
        for n in held:
            self.send(self.IT, 1, struct.pack("=III", now(), {"ctrl": CTRL, "shift": SHIFT}[n], 0))
        self.send(self.IT, 2, struct.pack("=IIII", 0, 0, 0, 0))
        self.sync()

    def write(self, words, enter=True):
        """Small letters with no accents: the layout is the American one."""
        for c in words:
            if c == "\n":
                self.tap(ENTER, 0.01)
            elif c in ABOVE or c.lower() != c:
                self.combo("shift", ABOVE.get(c, c.lower()))
            else:
                self.tap(LETTERS[c], 0.01)
        if enter:
            time.sleep(0.2)
            self.tap(ENTER)


class Mouse(Device):
    """Points in pixels of the outer desktop, which are the logical points of the nested one times its scale."""
    manager = "zwlr_virtual_pointer_manager_v1"

    def __init__(self, path, size):
        super().__init__(path)
        self.size = size

    def move(self, x, y):
        self.send(self.IT, 1, struct.pack("=5I", now(), round(x), round(y), *self.size))
        self.send(self.IT, 4)
        self.sync()

    def click(self, x, y, held=0.1, button=0x110):
        """When the button went down. It stays down 80 to 120 ms, as with a hand."""
        self.move(x, y)
        time.sleep(0.05)
        for down in (1, 0):
            self.send(self.IT, 2, struct.pack("=3I", now(), button, down))
            self.send(self.IT, 4)
            self.sync()
            if down:
                at = time.time()
                time.sleep(held)
        return at

    def drag(self, x0, y0, x1, y1, seconds=0.3):
        steps = max(20, round(seconds / 0.015))
        self.move(x0, y0)
        time.sleep(0.1)
        self.button(True)
        time.sleep(0.1)
        for n in range(1, steps + 1):
            self.move(x0 + (x1 - x0) * n / steps, y0 + (y1 - y0) * n / steps)
            time.sleep(0.015)
        time.sleep(0.1)
        self.button(False)

    def button(self, down):
        self.send(self.IT, 2, struct.pack("=3I", now(), 0x110, int(down)))
        self.send(self.IT, 4)
        self.sync()
