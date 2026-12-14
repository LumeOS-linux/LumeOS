"""scripts/ui-smoke apps/lume-edit/smoke.py .out/lume-edit

Real keys and clicks on lume-edit, isolated: typing and saving, find and
replace, undo, the line keys (each one against what the GNOME Text Editor
wrote for the same keys), the implicit final newline, a real Tab, the find
capsule over the text and its yellow matches, wrapping, tabs and reopening
one, the unsaved-close dialog, drafts, a second instance handing its file
over, the clipboard, the theme switched live and quitting.
The files are made up here, under the run's own directory.
"""
import json, os, pathlib, subprocess, sys, time

WORK = pathlib.Path(os.environ['UI_SMOKE_WORK'])
FILES = WORK / 'files'
FILES.mkdir(exist_ok=True)
(FILES / 'a.txt').write_text('hello world\n')
(FILES / 'b.txt').write_text('second file\n')
sys.argv[2:] = [str(FILES / 'a.txt')]

from ui_smoke import CONFIG, STATE, app, wait  # noqa: E402  starts the app

A, B = FILES / 'a.txt', FILES / 'b.txt'
DRAFTS, SESSION = STATE / 'lume-edit/drafts', STATE / 'lume-edit/session.json'


def title():
    def find(node):
        if node.get('app_id'):
            return node.get('name') or ''
        return next((t for n in node['nodes'] + node['floating_nodes'] if (t := find(n)) is not None), None)
    return find(app.swaymsg('-t', 'get_tree'))


def titled(want, seconds=4):
    return wait(lambda: title() == want, seconds) and title()


def windows():
    def count(node):
        return bool(node.get('app_id')) + sum(count(n) for n in node['nodes'] + node['floating_nodes'])
    return count(app.swaymsg('-t', 'get_tree'))


def saved(path, want, seconds=4):
    return wait(lambda: path.read_text() == want, seconds) and path.read_text()


# A draft is kept as the file would be saved: with the implicit final newline.
def drafts():
    return sorted(p.read_text() for p in DRAFTS.glob('*.txt')) if DRAFTS.exists() else []


app.check('opens the file', titled('a.txt', 6), 'a.txt')

app.key('ctrl+Home')
app.type('X')
app.check('an edit shows the dot', titled('• a.txt'), '• a.txt')
app.key('ctrl+s')
app.check('Ctrl+S saves', (saved(A, 'Xhello world\n'), titled('a.txt')), ('Xhello world\n', 'a.txt'))

app.key('ctrl+h')
app.type('world')
app.key('Tab')
app.type('there')
app.key('Return')
time.sleep(0.4)
app.key('Escape')
app.key('ctrl+s')
app.check('replace, then save', saved(A, 'Xhello there\n'), 'Xhello there\n')
app.key('ctrl+z')
app.key('ctrl+s')
app.check('undo the replace', saved(A, 'Xhello world\n'), 'Xhello world\n')

app.key('ctrl+a')
app.key('ctrl+c')
# The final newline is implicit: not selected, not copied (as in GNOME).
app.check('Ctrl+A, Ctrl+C', wait(lambda: app.clipboard() == 'Xhello world', 3) and app.clipboard(), 'Xhello world')

# The line keys. Each case: write TEXT, Ctrl+Home, the moves, the key, type Z,
# save, read the disk. The expected files are the GNOME Text Editor's.
TEXT = 'alpha 41 beta\ngamma delta\n\nepsilon zeta'
CASES = [
    ('ctrl+d', [], 'Zgamma delta\n\nepsilon zeta\n'),
    ('ctrl+alt+d', [], 'alpha 41 beta\nZalpha 41 beta\ngamma delta\n\nepsilon zeta\n'),
    ('alt+Down', [], 'gamma delta\nZ\nepsilon zeta\n'),
    ('alt+Up', ['Down'], 'Zalpha 41 beta\n\nepsilon zeta\n'),
    ('ctrl+l', [], 'Zgamma delta\n\nepsilon zeta\n'),
    ('ctrl+shift+BackSpace', ['Right'] * 8, 'Z beta\ngamma delta\n\nepsilon zeta\n'),
    ('ctrl+shift+Delete', ['Right'] * 6, 'alpha Z\ngamma delta\n\nepsilon zeta\n'),
    ('Insert', [], 'Zlpha 41 beta\ngamma delta\n\nepsilon zeta\n'),
    ('ctrl+Down', [], 'alpha 41 beta\ngamma deltaZ\n\nepsilon zeta\n'),
    ('ctrl+Up', ['Down'] * 3, 'alpha 41 beta\ngamma delta\nZ\nepsilon zeta\n'),
    ('ctrl+End', [], 'alpha 41 beta\ngamma delta\n\nepsilon zetaZ\n'),
    ('Tab', [], '\tZalpha 41 beta\ngamma delta\n\nepsilon zeta\n'),
]


def case(key, moves, typed='Z'):
    app.key('ctrl+a')
    app.type(TEXT)
    app.key('ctrl+Home')
    for move in moves:
        app.key(move)
    app.key(key)
    if typed:
        app.type(typed)
    if key == 'Insert':
        app.key('Insert')
    before = A.stat().st_mtime_ns
    app.key('ctrl+s')
    wait(lambda: A.stat().st_mtime_ns != before, 3)
    time.sleep(0.2)
    return A.read_text()


for key, moves, want in CASES:
    app.check(f'{key} (as GNOME)', case(key, moves), want)
app.check('Tab over two lines', case('Tab', ['shift+Down', 'shift+End'], ''),
          '\talpha 41 beta\n\tgamma delta\n\nepsilon zeta\n')
for key in ('ctrl+Home', 'shift+Down', 'shift+End', 'shift+Tab', 'ctrl+s'):
    app.key(key)
app.check('Shift+Tab takes them back', saved(A, TEXT + '\n'), TEXT + '\n')

# The find capsule floats over the text: the start of the lines stays put
# (no match there), and the match is painted yellow.
app.key('ctrl+a')
app.type(TEXT)
app.key('ctrl+Home')
time.sleep(0.4)
under = app.pixels()
app.key('ctrl+f')
app.type('delta')
time.sleep(0.6)
over = app.pixels()
app.shot('edit-find-capsule')
region = [(x, y) for x in range(2, 60, 2) for y in range(44, 130, 2)]
app.check('the capsule does not push the text', sum(under(x, y) != over(x, y) for x, y in region), 0)
yellow = sum(1 for x in range(0, 400, 2) for y in range(44, 130, 2)
             if (lambda p: p[0] > 200 and p[1] > 170 and p[2] < 120)(over(x, y)))
app.check('the match is painted yellow', yellow > 20, True)
app.key('Escape')
app.key('ctrl+s')
saved(A, TEXT + '\n')

WRAP = CONFIG / 'cosmic/org.lumeos.Edit/v1/word_wrap'
app.key('alt+w')
app.check('Alt+W turns wrapping off (kept)', wait(lambda: WRAP.exists() and WRAP.read_text().strip() == 'false', 3), True)
app.key('alt+w')
app.check('Alt+W turns it back on', wait(lambda: WRAP.exists() and WRAP.read_text().strip() == 'true', 3), True)

app.key('ctrl+t')
app.check('Ctrl+T: a new tab', titled('Untitled'), 'Untitled')
app.type('a draft')
app.check('the draft is kept (3 s)', wait(lambda: drafts() == ['a draft\n'], 6) and drafts(), ['a draft\n'])
app.key('ctrl+Tab')
app.check('Ctrl+Tab', titled('a.txt'), 'a.txt')
app.key('alt+2')
app.check('Alt+2', titled('• Untitled'), '• Untitled')

app.key('ctrl+w')
time.sleep(0.6)
app.shot('edit-close-dialog')
app.key('Escape')
time.sleep(0.4)
app.check('Escape keeps the unsaved tab', (title(), drafts()), ('• Untitled', ['a draft\n']))

second = subprocess.run([sys.argv[1], str(B)], capture_output=True, timeout=15)
app.check('a 2nd instance hands its file over', (second.returncode, titled('b.txt', 6), windows()), (0, 'b.txt', 1))

app.key('ctrl+w')
app.check('Ctrl+W closes the saved tab', titled('\u2022 Untitled'), '\u2022 Untitled')
app.key('ctrl+shift+t')
app.check('Ctrl+Shift+T reopens it', titled('b.txt'), 'b.txt')

before = app.pixels()(-40, -40)
app.dark(True)
after = app.pixels()(-40, -40)
app.check('the theme switches live', (sum(before) > 600, sum(after) < 150), (True, True))
app.shot('edit-dark')

app.key('ctrl+q')
app.check('Ctrl+Q quits', wait(lambda: app.process.poll() is not None, 6) and app.process.returncode, 0)
session = json.loads(SESSION.read_text()) if SESSION.exists() else {}
app.check('the session keeps the three tabs', len(session.get('tabs', [])), 3)
app.check('the draft outlives the quit', drafts(), ['a draft\n'])

app.sway.terminate()
app.sway.wait(5)
print(f'{app.fails} failed', flush=True)
sys.exit(min(app.fails, 100))
