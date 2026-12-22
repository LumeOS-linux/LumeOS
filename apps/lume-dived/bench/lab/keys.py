"""A keyboard of the bench on the outer desktop, for the keys only the user has (Esc twice).

It stays plugged in from the start and has a whole layout. `wtype` plugs a new one in at each call, with a
layout made of the asked keys only, and what the nested lume-comp sees of the first key is not reliable.
"""
import ctypes, os, socket, struct, tempfile, time

ESC, SHIFT = 1, 42  # evdev codes


class Rules(ctypes.Structure):
    _fields_ = [(name, ctypes.c_char_p) for name in ("rules", "model", "layout", "variant", "options")]


def layout_text(layout="us"):
    lib = ctypes.CDLL("libxkbcommon.so.0")
    lib.xkb_context_new.restype = lib.xkb_keymap_new_from_names.restype = lib.xkb_keymap_get_as_string.restype = ctypes.c_void_p
    lib.xkb_keymap_new_from_names.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int]
    lib.xkb_keymap_get_as_string.argtypes = [ctypes.c_void_p, ctypes.c_int]
    keymap = lib.xkb_keymap_new_from_names(lib.xkb_context_new(0), ctypes.byref(Rules(layout=layout.encode())), 0)
    return ctypes.string_at(lib.xkb_keymap_get_as_string(keymap, 1)) + b"\0"


class Keyboard:
    REGISTRY, SYNC, SEAT, MANAGER, KEYS = 2, 3, 4, 5, 6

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
        for interface, id in (("wl_seat", self.SEAT), ("zwp_virtual_keyboard_manager_v1", self.MANAGER)):
            word = interface.encode() + b"\0"
            self.send(self.REGISTRY, 0, struct.pack("=II", names[interface], len(word)) + word.ljust(-(-len(word) // 4) * 4, b"\0") + struct.pack("=II", 1, id))
        self.send(self.MANAGER, 0, struct.pack("=II", self.SEAT, self.KEYS))
        text = layout_text()
        with tempfile.TemporaryFile() as file:
            file.write(text)
            file.flush()
            self.send(self.KEYS, 0, struct.pack("=II", 1, len(text)), file.fileno())
        self.tap(SHIFT)  # the desktop takes the layout with the first key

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

    def tap(self, key, held=0.03):
        """Presses and lets go. When it was pressed."""
        now = lambda: int(time.monotonic() * 1000) & 0xffffffff
        self.send(self.KEYS, 1, struct.pack("=III", now(), key, 1))
        self.sync()
        at = time.time()
        time.sleep(held)
        self.send(self.KEYS, 1, struct.pack("=III", now(), key, 0))
        self.sync()
        return at
