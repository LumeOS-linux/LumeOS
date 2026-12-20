"""A room for the lab: real PipeWire with a virtual speaker, a virtual microphone and the air between
them. Nothing here can reach the real sound card: the server is private and has no hardware.
"""
import array, contextlib, math, random, subprocess, time, wave

RATE = 48000
# How loud the microphone hears the speaker, and where the speaker starts to distort. In the bad one
# the echo is 14 dB louder than the person and more than half of it is distortion.
ROOMS = {"notebook": (1.0, 0.12), "bad": (2.0, 0.06)}
CONFIG = """
context.objects = [
  { factory = adapter args = { factory.name = support.null-audio-sink node.name = "speaker"
      media.class = Audio/Sink audio.position = [ FL FR ] priority.session = 1000 } }
  { factory = adapter args = { factory.name = support.null-audio-sink node.name = "air"
      media.class = Audio/Sink audio.position = [ MONO ] priority.session = 100 } }
]
context.modules = [
  { name = libpipewire-module-loopback args = { audio.position = [ MONO ]
      capture.props = { node.name = "mic.in" stream.capture.sink = true target.object = "air" }
      playback.props = { node.name = "mic" media.class = Audio/Source priority.session = 1000 } } }
  { name = libpipewire-module-filter-chain args = {
      node.name = "room" audio.channels = 1 audio.position = [ MONO ]
      filter.graph = {
        nodes = [
          { type = builtin name = cone label = clamp control = { Min = -%(clip)s Max = %(clip)s } }
          { type = builtin name = walls label = convolver config = { filename = "%(walls)s" gain = %(gain)s } }
        ]
        links = [ { output = "cone:Out" input = "walls:In" } ] }
      capture.props = { node.name = "room.in" stream.capture.sink = true target.object = "speaker" }
      playback.props = { node.name = "room.out" target.object = "air" } } }
]
"""


def walls(path):
    """Impulse response: the sound arrives after 8 ms and keeps bouncing for about 100 ms."""
    rng = random.Random(4)
    echo = [0.0] * int(0.15 * RATE)
    echo[int(0.008 * RATE)] = 1
    for _ in range(90):
        at = 0.010 + rng.random() ** 1.5 * 0.13
        echo[int(at * RATE)] += rng.choice((-1, 1)) * 0.5 * math.exp(-at / 0.035)
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1), w.setsampwidth(2), w.setframerate(RATE)
        w.writeframes(array.array("h", (max(-32768, min(32767, int(v * 20000))) for v in echo)).tobytes())


def furnish(root, env, start, kind):
    """Starts the private PipeWire in one of the `ROOMS`. Returns `say(file)`, the person talking."""
    gain, clip = ROOMS[kind]
    walls(root / "walls.wav")
    conf = root / "config/pipewire/pipewire.conf.d"
    conf.mkdir(parents=True)
    (conf / "room.conf").write_text(CONFIG % {"walls": root / "walls.wav", "gain": gain, "clip": clip})
    start(["pipewire"], "pipewire")
    time.sleep(0.6)
    start(["wireplumber", "-p", "policy"], "wireplumber")  # the profile without hardware
    time.sleep(1.2)
    raw = ["--raw", "--rate", "24000", "--channels", "1", "--format", "s16"]
    return lambda pcm: start(["pw-play", *raw, "--target", "air", "--volume", "0.6", str(pcm)], f"say-{pcm.stem}")
