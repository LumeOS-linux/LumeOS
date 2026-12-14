"""scripts/ui-smoke apps/lume-monitor/smoke.py .out/lume-monitor open

The sampler is a made-up one (LUME_PROCMON): twenty apps, "App 01" on top,
nothing of this machine in it and nothing that can be ended.
"""
import os, pathlib, socket, time

WORK = pathlib.Path(os.environ['UI_SMOKE_WORK'])
SAMPLER = WORK / 'sampler.py'
SAMPLER.write_text('''
import json, os, select, sys, time
GB = 1 << 30
def proc(i, n):
    return dict(pid=1000 * i + n, start=1, name=f"helper {n}", comm="helper", cpu=.001 * (9 - n), mem=GB // 50, swap=0,
                gpu=0., gpuMem=0, threads=2, state="S", mine=True, protected=False)
def group(i):
    return dict(key=f"{i}:1", pids=[1000 * i + n for n in range(8)], count=8, threads=16, cpu=.4 / i, mem=GB // i, ram=GB // i,
                swap=0, gpuMem=0, gpuVram=0, gpu=0., name=f"App {i:02}", kind="app", appId="", unit="", host=0, rootPid=1000 * i,
                rootName="", killable=True, protected=False, reason="", procs=[proc(i, n) for n in range(8)], names="helper")
sample = dict(ev="sample", t=0., dt=.5, ncpu=4, cpu=.2, cores=[.1, .5, .9, 0.], procCount=160, groupCount=20,
    mem=dict(total=16 * GB, used=6 * GB, available=10 * GB, apps=4 * GB, shared=0, gpu=0, gpuPool=0, kernel=GB, zram=0, cache=GB,
             swapTotal=0, swapUsed=0),
    gpu=dict(busy=.1, gtt=GB, gttTotal=8 * GB, vram=0, vramTotal=0), temps=[dict(id="cpu", label="CPU", temp=50.)],
    fans=[], power=dict(soc=9.), clocks=dict(cpuMax=4000, cpuAvg=2000, gpu=900), load=[1., 1., 1.],
    psi=dict(memorySome=0., memoryFull=0., cpuSome=0., cpuFull=0.), full=False, alive=[], watchV=0,
    groups=[group(i) for i in range(1, 21)])
while True:
    sample["t"] += 1
    print(json.dumps(sample), flush=True)
    if select.select([sys.stdin], [], [], 1)[0] and not os.read(0, 65536):
        break
''')
os.environ |= {'LUME_PROCMON': str(SAMPLER), 'LUME_PROC_DRYRUN': '1'}

from ui_smoke import app, wait  # noqa: E402  starts the app

WHITE = (255, 255, 255)
SEARCH_TOP, LIST_TOP, LIST_BOTTOM, ROW = 270, 326, 784, 54


def say(word):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(3)
        s.connect(str(WORK / 'rt/lume-monitor.sock'))
        s.sendall(word.encode() + b'\n')
        s.shutdown(socket.SHUT_WR)
        return s.recv(100).decode().strip()


def blue(c):
    return c[2] - c[0] > 90


def searching():
    """The field's accent ring."""
    time.sleep(0.4)
    return blue(app.pixels()(300, SEARCH_TOP))


def rows():
    """How many of the list's rows on the screen have a name."""
    time.sleep(0.6)
    at = app.pixels()
    return sum(any(at(x, LIST_TOP + n * ROW + 18) != WHITE for x in range(60, 110)) for n in range(8))


def opened():
    """The opened row's inset: its top and bottom on the screen."""
    time.sleep(0.8)
    at = app.pixels()
    ys = [y for y in range(LIST_TOP, LIST_BOTTOM) if at(30, y) == (240, 240, 240)]
    return (ys[0], ys[-1]) if ys else None


def selected(tab):
    return app.pixels()(14 + tab * 134 + 100, 25) != WHITE


app.check('size', app.window()[2:], (556, 842))
app.check('the list', rows(), 8)
app.check('the search waits for a key', searching(), False)

app.key('Tab')
app.check('Tab: the next tab', (selected(0), selected(1)), (False, True))
app.click(70, 50)
app.check('a click on a tile', (selected(0), selected(1)), (True, False))

app.type('07')
app.check('typing searches', (searching(), rows()), (True, 1))
app.key('Escape')
app.check('Escape clears the search', (searching(), rows()), (True, 8))
app.key('Escape')
app.check('Escape leaves the field', (searching(), say('status')), (False, 'shown'))

app.click(150, LIST_TOP + 6 * ROW + 26)
first = opened()
app.shot('monitor-opened')
app.check('an opened row is in view whole', bool(first) and first[1] - first[0] > 250 and first[1] >= LIST_BOTTOM - 3, True)
app.key('Escape')
app.check('Escape closes the row', (opened(), say('status')), (None, 'shown'))

app.click(200, SEARCH_TOP + 14)
app.check('a click on the field', searching(), True)
app.key('Escape')
app.check('Escape leaves it again', (searching(), say('status')), (False, 'shown'))
app.key('Escape')
app.check('Escape closes the window', (bool(wait(lambda: say('status') == 'hidden', 3)), app.window()), (True, None))
say('open')
app.check('open again', bool(wait(app.window, 5)), True)
app.done()
