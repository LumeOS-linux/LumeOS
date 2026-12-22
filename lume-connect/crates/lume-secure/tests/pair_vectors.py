#!/usr/bin/env python3
"""Makes android/app/src/test/resources/pair-vectors.json, which `pair.rs` and `PairFormat.kt` are both tested
against. A third implementation on purpose: it shares no code with either (Python's `cryptography`), and says the
format again from the design. Everything in it is made up here from labels; no key of a real pair.

    python3 pair_vectors.py > ../../../android/app/src/test/resources/pair-vectors.json
"""
import hashlib, hmac, json, struct
from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.kdf.hkdf import HKDF
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

P = 2**256 - 2**224 + 2**192 + 2**96 - 1
B = 0x5AC635D8AA3A93E7B3EBBD55769886BC651D06B0CC53B0F63BCE3C3E27D2604B
VERSION = b"\x01"


def made(label):
    return hashlib.sha256(b"lume test vector " + label.encode()).digest()


def fields(*parts):
    return b"".join(struct.pack(">I", len(p)) + p for p in parts)


def mac(key, *parts):
    return hmac.new(key, b"".join(parts), hashlib.sha256).digest()


def hkdf(salt, ikm, info, size=32):
    return HKDF(hashes.SHA256(), size, salt, info).derive(ikm)


def private(label):
    return ec.derive_private_key(int.from_bytes(made(label), "big") >> 1, ec.SECP256R1())


def point(key):
    return key.public_key().public_bytes(Encoding.X962, PublicFormat.UncompressedPoint)


def scalar(key):
    return key.private_numbers().private_value.to_bytes(32, "big")


def exchange(mine, theirs):
    return mine.exchange(ec.ECDH(), theirs.public_key())


def pairing(name, pc, device, accept):
    """`accept(shared, code)` picks the first case of the kind wanted."""
    pc, device = pc.encode(), device.encode()
    pc_key, pc_nonce, dev_nonce = private(name + " pc"), made(name + " pc nonce"), made(name + " device nonce")
    for i in range(100_000):
        dev_key = private(f"{name} device {i}")
        shared = exchange(pc_key, dev_key)
        commit = hashlib.sha256(b"LMKP1 commit" + fields(VERSION, pc, device, point(pc_key), pc_nonce)).digest()
        t = hashlib.sha256(b"LMKP1" + fields(
            VERSION, pc, device, commit, point(dev_key), dev_nonce, point(pc_key), pc_nonce)).digest()
        code = "%06d" % (int.from_bytes(hkdf(t, shared, b"LMKP1 code", 8), "big") % 1_000_000)
        if accept(shared, code):
            break
    else:
        raise SystemExit("no such case")
    key = hkdf(t, shared, b"LMKP1 key")
    uses = {u: hkdf(bytes(32), key, b"LMPK1 " + u.encode()) for u in ("exec", "prove", "universal", "sidecar")}
    d1, d2 = made(name + " d1"), made(name + " d2")
    d = fields(pc, device, d1, d2)
    return {
        "name": name, "pc": pc.decode(), "device": device.decode(),
        "pc_private": scalar(pc_key), "pc_point": point(pc_key), "pc_nonce": pc_nonce,
        "device_private": scalar(dev_key), "device_point": point(dev_key), "device_nonce": dev_nonce,
        "commit": commit, "shared": shared, "transcript": t, "key": key, "code": code, "uses": uses,
        "d1": d1, "d2": d2,
        "pc_proof": mac(uses["prove"], b"LMPK1 prove pc", d), "device_proof": mac(uses["prove"], b"LMPK1 prove dev", d),
    }


def sealed(name, pc, device, key, request, response):
    pc, device = pc.encode(), device.encode()
    pc_key, dev_key = private(name + " pc"), private(name + " device")
    rid, pc_nonce, dev_nonce = made(name + " id")[:16], made(name + " pc nonce"), made(name + " device nonce")
    a = fields(VERSION, pc, device, rid, pc_nonce, point(pc_key))
    b = a + fields(dev_nonce, point(dev_key))
    shared = exchange(pc_key, dev_key)
    t = hashlib.sha256(b"LMEX1" + b).digest()
    out = {
        "name": name, "pc": pc.decode(), "device": device.decode(), "id": rid, "exec_key": key,
        "pc_private": scalar(pc_key), "pc_point": point(pc_key), "pc_nonce": pc_nonce,
        "device_private": scalar(dev_key), "device_point": point(dev_key), "device_nonce": dev_nonce,
        "shared": shared, "open_proof": mac(key, b"LMEX1 open", a), "ready_proof": mac(key, b"LMEX1 ready", b),
    }
    for way, sender, to, text in (("req", pc, device, request), ("res", device, pc, response)):
        k = hkdf(t, shared + key, b"LMEX1 " + way.encode())
        aad = fields(VERSION, way.encode(), sender, to, rid)
        out |= {way + "_key": k, way + "_plain": text.encode(), way + "_sealed": AESGCM(k).encrypt(bytes(12), text.encode(), aad)}
    return out


def times(f, g, m):
    """f·g mod the cubic x³ + m[1]·x + m[0]; polynomials are lists, x⁰ first."""
    r = [0] * 5
    for i, a in enumerate(f):
        for j, b in enumerate(g):
            r[i + j] = (r[i + j] + a * b) % P
    for k in (4, 3):
        r[k - 2], r[k - 3] = (r[k - 2] - r[k] * m[1]) % P, (r[k - 3] - r[k] * m[0]) % P
    return r[:3]


def x_of(y):
    """The x of the point with this y, where there is just one: the root of x³ - 3x + b - y², by its gcd with x^p - x."""
    m = [(B - y * y) % P, P - 3]
    power, square, n = [1, 0, 0], [0, 1, 0], P
    while n:
        if n & 1:
            power = times(power, square, m)
        square, n = times(square, square, m), n >> 1
    a, b = m + [0, 1], [power[0], (power[1] - 1) % P, power[2]]
    while any(b):
        while not b[-1]:
            b.pop()
        inverse = pow(b[-1], -1, P)
        while len(a) >= len(b):
            q, at = a[-1] * inverse % P, len(a) - len(b)
            for i, c in enumerate(b):
                a[at + i] = (a[at + i] - q * c) % P
            a.pop()
        a, b = b, a or [0]
    return -a[0] * pow(a[1], -1, P) % P if len(a) == 2 else None


def bad_points():
    good = point(private("a good point"))
    x = next(x for x in range(1, 1000) if pow((x**3 - 3 * x + B) % P, (P - 1) // 2, P) == 1)
    y = pow((x**3 - 3 * x + B) % P, (P + 1) // 4, P).to_bytes(32, "big")
    small_y = next(v for v in range(1, 1000) if x_of(v) is not None)
    its_x = x_of(small_y).to_bytes(32, "big")
    return {
        "nothing": b"", "infinity": b"\0", "infinity, padded": bytes(65), "zero coordinates": b"\4" + bytes(64),
        "one byte short": good[:-1], "one byte long": good + b"\0",
        "compressed": bytes([2 + (good[64] & 1)]) + good[1:33],
        "hybrid prefix": bytes([6 + (good[64] & 1)]) + good[1:],
        "off the curve": good[:64] + bytes([good[64] ^ 1]),
        "x not reduced": b"\4" + (x + P).to_bytes(32, "big") + y,
        "y not reduced": b"\4" + its_x + (small_y + P).to_bytes(32, "big"),
    }, {
        "any": good, "x is small": b"\4" + x.to_bytes(32, "big") + y,
        "y is small": b"\4" + its_x + small_y.to_bytes(32, "big"),
    }


def plain(v):
    if isinstance(v, bytes):
        return v.hex()
    if isinstance(v, dict):
        return {k: plain(x) for k, x in v.items()}
    return [plain(x) for x in v] if isinstance(v, list) else v


pairs = [
    pairing("ordinary", "gr08", "s22", lambda z, c: z[0] and c[0] != "0"),
    pairing("a secret that starts with a zero byte", "gr08", "tab", lambda z, c: not z[0]),
    pairing("a code that starts with zeros", "computador do João", "tablet é", lambda z, c: c.startswith("00")),
]
k = pairs[0]["uses"]["exec"]
bad, good = bad_points()
print(json.dumps(plain({
    "pairings": pairs,
    "sealed": [
        sealed("a command", "gr08", "s22", k, '{"command":"echo olá"}', '{"ok":true}'),
        sealed("empty texts", "computador do João", "tablet é", k, "", ""),
        sealed("ids whose joined bytes are the same", "gr08s", "22", k, "x", "y"),
    ],
    "good_points": good, "bad_points": bad,
}), indent=1, ensure_ascii=False))
