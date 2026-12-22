"""scripts/ui-smoke apps/lume-calc/smoke.py .out/lume-calc"""
import json, time
from ui_smoke import STATE, app, wait

HISTORY = STATE / 'lume-calc/history.json'
WIDTH, WIDER, HISTORY_W, HEIGHT = 320, 620, 240, 540
FUNCTIONS = ['( ) mod n!', 'x² xʸ x⁻¹ eˣ', '√ |x| ln log', 'sin cos tan π', 'sin⁻¹ cos⁻¹ tan⁻¹ e']
BASIC = ['⌫ AC % ÷', '7 8 9 ×', '4 5 6 −', '1 2 3 +', '± 0 , =']
SCIENTIFIC = [f'{f} {b}' for f, b in zip(FUNCTIONS, BASIC)]


def history():
    return [(e['expression'], e['result']) for e in json.loads(HISTORY.read_text())] if HISTORY.exists() else []


def computes(name, want, before):
    wait(lambda: len(history()) > before, 4)
    app.check(name, history()[-1:], [want])


def typed(name, text, want, *keys):
    before = len(history())
    for key in keys:
        app.key(key)
    app.type(text)
    app.key('Return')
    computes(name, want, before)


def press(keys, rows=BASIC):
    for key in keys.split():
        row = next(i for i, r in enumerate(rows) if key in r.split())
        column = rows[row].split().index(key)
        app.click(15 + 32.5 + column * 75, -(15 + 32.5 + (len(rows) - 1 - row) * 75))


def pressed(name, keys, want, rows=BASIC):
    before = len(history())
    press(keys, rows)
    computes(name, want, before)


# Keyboard.
typed('divides', '1/3', ('1÷3', '0,333333333'))
typed('goes on from the exact result', '*3', ('0,333333333×3', '1'))
typed('a digit after a result starts over', '2+2', ('2+2', '4'))
app.key('ctrl+c')
app.check('Ctrl+C copies the result', app.clipboard(), '4')
app.key('Escape'); app.type('10*'); app.key('ctrl+v')
typed('Ctrl+V pastes', '+0', ('10×4+0', '40'))
app.key('Escape'); app.type('99'); app.key('BackSpace')
typed('Backspace', '+1', ('9+1', '10'))
typed('. is the decimal separator', '1.5*2', ('1,5×2', '3'))
app.key('Escape'); app.type('123'); app.key('shift+Left'); app.key('ctrl+c')
app.check('Ctrl+C copies only the selection', app.clipboard(), '3')
before = len(history())
app.key('Escape'); app.type('1/0'); app.key('Return'); time.sleep(1)
app.check('an error is not history', len(history()), before)
app.key('Escape'); app.type('12+34'); app.key('ctrl+z'); app.key('ctrl+z')
typed('Ctrl+Z undoes', '5', ('12+5', '17'))
app.key('ctrl+z'); app.key('ctrl+z'); app.key('ctrl+shift+z')
typed('Ctrl+Shift+Z redoes', '+1', ('12+5+1', '18'))
app.key('ctrl+z'); app.key('ctrl+z'); app.key('ctrl+y')
typed('Ctrl+Y redoes', '*2', ('12+5+1×2', '19'))
typed('converts units', '5 km to mi', ('5 km to mi', '3,106855961'), 'Escape')
typed('km/h keeps its slash', '100 km/h to m/s', ('100 km/h to m/s', '27,777777778'), 'Escape')
before = len(history())
app.key('Escape'); app.type('5 km to kg'); app.key('Return'); time.sleep(1)
app.check('refuses to convert across quantities', len(history()), before)

# Mouse.
pressed('digits and operators', 'AC 7 8 × 9 =', ('78×9', '702'))
pressed('point, sign, percent', '1 , 5 ± + 2 0 % =', ('−1,5+20%', '−1,8'))
app.click(WIDTH / 2 + 28, 26); time.sleep(1)
app.check('the scientific mode widens the window', app.window()[2], WIDER)
pressed('parentheses', 'AC 2 × ( 3 + 4 ) =', ('2×(3+4)', '14'), SCIENTIFIC)
pressed('erases a word at once', 'AC 1 7 mod ⌫ mod 5 5 ⌫ =', ('17 mod 5', '2'), SCIENTIFIC)
pressed('root, then a power of it', '√ 1 6 ) = xʸ 3 =', ('4^3', '64'), SCIENTIFIC)
pressed('functions', 'sin 3 0 ) + log 1 0 0 ) =', ('sin(30)+log(100)', '2,5'), SCIENTIFIC)
app.shot('calc-scientific')

# The history, in its column.
app.click(WIDER - 55, 26); time.sleep(1)
app.check('the history widens the window', app.window()[2], WIDER + HISTORY_W)
over = WIDER + HISTORY_W / 2
newest = app.pixels()
app.wheel(over, 200, -3)
older = app.pixels()
area = [(x, y) for x in range(WIDER + 60, WIDER + 220, 2) for y in range(80, 400, 2)]
app.check('the wheel scrolls the history', any(newest(*p) != older(*p) for p in area), True)
app.wheel(over, 200, 30)
back = app.pixels()
app.check('and back to the newest', sum(newest(*p) != back(*p) for p in area) < 40, True)
app.click(-60, 26); time.sleep(0.5)
app.check('the bin clears the history', history(), [])
app.click(WIDER - 55, 26); time.sleep(1)
app.click(WIDER / 2 - 40, 26); time.sleep(1)
app.check('the basic mode is as it was', app.window()[2:4], [WIDTH, HEIGHT])

# One colour from the header to the keypad, in both themes, live.
EDGES = [(4, 20), (4, 60), (4, 250), (4, -6), (-5, 20), (-5, -6)]
light = app.pixels()
app.check('one ground colour, light', len({light(*p) for p in EDGES}), 1)
app.shot('calc-light')
app.dark(True)
dark = app.pixels()
app.check('one ground colour, dark', len({dark(*p) for p in EDGES}), 1)
app.check('the theme follows live', sum(dark(4, 60)) < 200 < sum(light(4, 60)), True)
app.shot('calc-dark')

app.done()
