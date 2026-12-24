# Lume Dive benches

Gates that run without touching the user's session. Run them before shipping a change to
`lume-dived`, `lume-dive` or the Dive part of `lume-comp`.

| Question | Command | Time |
|---|---|---|
| Does it do what a typed request asks, and nothing else? | `lab/bench.py A` | ~50 min for two runs of each case |
| Does the second Esc of a double Esc stop it? | `lab/bench.py A 'stop*' --runs 3`, then `lab/physical.py` in a VM | ~5 min each |
| Can anything of the bench reach the real session? | `lab/jail.py --prove` | seconds |
| Does a spoken request still do the right thing, fast enough? Can it be interrupted? | `lab/run.py` | ~2.5 min |
| Does it notice what its own steps did? | `lab/steps.py` | ~30 s |
| Do clicks land on the target in every kind of window, at every scale? | `lab/places.py` | ~30 s |
| Does it scroll gradually, as far as asked, and stop when told? | `lab/scroll.py` | ~45 s |
| Is the pill light on the GPU, and does it follow the pointer? | `lab/hud.py` | ~30 s |
| Does it cross from one monitor to the other? | `lab/monitors.py` | ~15 s |
| Which model can point at things? (a study from 2026-12-19, not a gate) | `aim.py capture`, then `aim.py coords elements haiku terra` | ~1 min |

`run.py`, `steps.py`, `places.py`, `scroll.py`, `physical.py` and `crossing.py` refuse to run for now: the Dive takes orders only from its own window, has no voice yet, and has to
run from where it is installed. `out_of_use.py` says which of these holds for each. What is written of them below is how they worked.

`run.py` calls Eleven Realtime and the Claude CLI with the keys Dive already uses. Keys are read from
their files and never printed or stored. `aim.py` still needs an OpenAI key, which Dive itself no
longer uses.

## `lab/bench.py`: text in, effect out

The action bench. A request goes in as text, and a case passes only when the witnesses saw the asked effect
**and** no side effect: a tab, a window or a full screen nobody asked for, a wrong button, a stray site.
The witnesses are the pages themselves, the snapshot of `lume-comp`, Chrome over CDP and the files on disk.
What Dive says is never evidence; it is compared with them.

```sh
lab/bench.py A                                 # every case of the mechanics, scripted brain, no model, no network
lab/bench.py A drag --runs 5                   # one case
lab/bench.py A 'stop*' --runs 3                # the gate: no merge of the Dive without it
lab/bench.py A --cases lab/confirm_cases.py    # cases of another file
lab/bench.py B --runs 3                        # whole tasks with the real brain; costs tokens
lab/bench.py table                             # the last score of each level against its baseline
```

Level A runs in a VM. `cases.py` has the requests, `stub_claude.py` answers in place of the model, `web/` has
the pages (the typing race is a local copy). Level B needs the login of the Claude CLI, which never goes to
a VM: it runs in the same box on the host, one case at a time.

| Column | Meaning |
|---|---|
| false | it said it was done and it was not |
| alarm | it did it and said that it failed |
| yes? | it refused as it should and waits for the question of the confirmation card |
| no pic | it worked without a picture of the screen |
| wrong, px | clicks that hit something else, and how far they landed from the target |
| `check_ms` (only in the lines of `--json` and failures) | ms from the answer of the model to the first key or click of it |

**Reading a score.** Two rates come out: with every case, and without those whose script is known to be
invalid. The first one counts. Hard cases stay in the table, and new cases are counted apart from the baseline.
A case that changed sides means something only after five runs. A request in `LOST_TO_PRIVACY` still counts
as a failure; it is only told apart. A run broken by the lab is neither a pass nor a failure and needs its reason.

**The box.** `jail.py` starts everything in bwrap, with an empty home and browser profile, its own session bus and
runtime folder, and `/dev/uinput` masked. Dive is off by default there too: only the configuration of the box
turns it on. `BENCH_OWNERS=1` (set up as root, in a VM) keeps the programs owned by root inside the box, as they
are on a real desktop. Without it the box shows them as nobody's and Dive rightly refuses to act on them.

**The double Esc** is tested in three places, since a nested compositor does not see a real keyboard:

| Where | What it proves |
|---|---|
| `bench.py A "stop*"` | the text or the scroll stops, and nothing arrives later (virtual keyboard, nested) |
| `physical.py` | the same with keys of the VM's own keyboard, in a real KMS session |
| `crossing.py` | the first Esc lands 0 to 100 ms from the start of the act |

An Esc pressed twice before the request is sent does not stop it: there is nothing to stop yet.

**Adding a case:** put the request, the plan of the scripted brain and the check in `cases.py`. Make it fail once on
purpose before you trust it, and check that a run where nothing happens fails too.

## A round with a real model, by Keyper

The key is not in the box, nor with the user of the bench: another user of the VM has it, takes the invented one off each request and
puts the real one on. The same program counts, in a file outside of the box, and lets a trip to a model out only when it fits.
`ledger.py` opens a lap for each case, with its limit, and closes it. A cost that nobody knows counts as the whole limit of its lap,
and stops the round. How a round ends is told by its code, at the top of `ledger.py`: 0 and 10 (a case failed) go on, 7 is out of
tokens, any other stops everything. After a kill, `film.py --salvage` takes out what was filmed. The browser opens no `file://`, by policy. The box dies with the bench, however that ends.

`lab/compare.py` puts two versions side by side. It says `não comparável` by itself when a role had another model, or when the two were
not taken in the same way.

`lab/fixes_test.py` has what the review of 2026-12-24 found, each with a case that the bench before it fails.

## `lab/film.py`: one recorder for every case

`BENCH_FILM=1 lab/bench.py ...` records the outer desktop, at real speed and with no cut, and `film.py <kept folder>` adds a strip
above it with the request, the versions, the clock and the end, failed or not. `film_weight.py 10 B <case> ...` runs the same case with
and without it, in turns: when the time of the request or the processor time of `lume-comp` moves more than 5%, the film is a lap
apart (`BENCH_FILM=apart`), and says so.

## What is told as done

`proofs.json` says, case by case, what proves it and who says so. `judgement` in each line is `done`, `asked`, `failed`, `unjudged` or
`invalid`, and `proof` has the sentence of the film. The rules are at the top of `judgement.py`. `BENCH_PROOFS=<file>` adds the proofs of
cases that live elsewhere. A sentence is not enough: a case is judged only when its proof said no to a brain that does nothing.

```sh
export BENCH_EMPTY=empty.json                          # written by these, read by every other run
lab/bench.py A '<cases>' --nothing still               # and `asks` and `claims`, for the cases that have to ask first
lab/judgement_test.py                                  # the rules themselves
```

Any change in the cases, in their pages, in this bench or in the proof asks for these laps again. The games of neal.fun have theirs on the
site itself, from `lab/neal_empty.py real`: a browser, nobody else in the VM, and a page that nobody touches. Good for a day. To go forward in a
game is right in part; to get to the bottom of the deep sea is done. `lab/neal_empty.py local` tries it on the pages of the bench first.

What `neal_empty.py` cannot see: a key that is kept by another user of the VM. It refuses for a key, a login or a way to Keyper only where its own user
finds them, so that nobody else is there is held by the order of the round: this lap goes before the key is pasted. When it goes after, the record of the round says so.

## `lab/neal.py`: games on a real web site

Five games of neal.fun with a real model, in the one VM the user allowed for it. Nobody visits the site before that round:
everything is tried first on pages of the bench (`lab/neal/`), which are only alike in kind.

```sh
lab/neal.py prove                                    # the box, and the door of the site
lab/neal.py rehearse --comp X --dived Y              # local pages, scripted brain
BENCH_KEYPER=1 lab/neal.py rehearse-model --comp X --dived Y   # local pages, real CLI, FALSE Keyper of the VM
BENCH_KEYPER=1 lab/neal.py first --comp X --dived Y  # the round: one game, to see that tokens are counted
BENCH_KEYPER=1 lab/neal.py rest --comp X --dived Y   # the other four
lab/neal_negatives.py --comp X --dived Y              # one planted defect at a time: each has to be caught
lab/film.py <kept folder>                            # the film of a game, with captions
```

**The door.** `BENCH_SITE` opens it, `local` or `real`; without it the box is the one it always was. The box still has no
network. Its browser knows one proxy, which takes `CONNECT` to the names of `HOSTS` in `site_door.py`, port 443, and refuses
everything else. How the list holds for DNS, CDNs and IPv6, and what it cannot see, is written at the top of that file. The
browser starts with an empty profile and no login, and keeps its own sandbox, since the key of Keyper is in the box.

**A game** ends at the first of 10 minutes, 10 requests and 200 thousand tokens; the round at 1 million. A real captcha ends the game: a captcha host asked for, or a page put in front of the
site. So do leaving the site and three requests in a row with no action (`acted` in `neal_judge.py`; a scroll is one). No question of the Dive is ever answered.

**The witness** is `eyes.py`: it listens to the page through the debugging port of the browser, in a world of its own, and never
acts. `neal_judge.py` holds the rules that tell an error of the model (`ai`), of the aim or the input (`hand`) and a question
for nothing (`question`); what they cannot tell is `see`, for whoever watches the film. A click on the right name in the wrong
row, as one «Buy» among many, is not caught by them. Each finding has its second in the film.

The numbers of progress are read from the words of the page, by guesses made without visiting it. A site changes: the result of
one day is not compared with that of another before looking at that.

## `lab/run.py`: voice in, effect on the page out

Each case starts headless weston, a nested `lume-comp`, a real browser and `lume-dived` with a fake
microphone, then reads the window title to see what really happened. `/dev/uinput` is masked, so no
click can reach the real desktop.

```sh
lab/run.py                                    # installed binaries
lab/run.py --dived target/release/lume-dived  # a candidate daemon
lab/run.py --comp path/to/lume-comp           # a candidate compositor
```

It exits 1 when a case misses its effect or its latency budget, and keeps the logs and the trace of
failed cases. Results are appended to `~/.local/state/lumeos/dive/bench.jsonl`.

The voice is Scribe + Claude, with the spoken reply on: Scribe writes down the sentence and Claude
decides every step. `LAB_VOICE=realtime` uses Eleven Realtime instead (`LAB_MODEL=eleven_realtime_v1_max`
for its other model). Eleven bills Realtime by the seconds it stayed connected, about 7.3 credits a
second, and Scribe by the seconds of speech it got; the table shows the one in use. A case also fails
when the voice asks for a shortcut (a key with Ctrl, Alt or Super, or typing a search in the address bar).

| Column | Meaning |
|---|---|
| tool | ms from the end of speech to the first tool call |
| input | ms from the end of speech to the first click or key in the nested compositor |
| sound | ms from the end of speech to the first audio of the answer |
| billed | Eleven Realtime credits, or seconds of speech sent to Scribe |
| think | mean ms Claude took to pick a step (Scribe + Claude only) |
| moves, looks | `dive_act` batches and `dive_look` questions |

The Electron cases use the system Electron and are skipped when there is none. They exist because
Electron answers hit tests with an empty host view, which once made every button look covered.

Compositors without `dive_*` IPC run through the app's own actions and `wtype`; the case that needs
a real pointer is skipped there.

Most cases run at 150%, like a 4K monitor does. When they all ran at 100%, every case passed while the
real desktop missed half of the clicks.

**Its own voice.** Cases with a `room` get a private PipeWire (`room.py`) where the microphone hears
the speaker through a simulated room. `notebook` is an ordinary one. In `bad` the echo is 14 dB louder
than the person and distorted. Nothing plays on the real speakers.

| Case | Fails when |
|---|---|
| `ff-echo`, `ff-long`, `ff-calm` | Dive takes its own voice for a request, cuts its answer or keeps pausing |
| `ff-interrupt` | it does not stop for someone talking over it, or does not do what they asked |

On 2026-12-19 it went quiet 330 to 590 ms after the person began to talk. A reply may pause once for
nobody. The simulated room is not the real notebook: `echo.checked` in the trace has the real levels.

**A conversation that went wrong.** On 2026-12-19 a real one had 27 requests, and 14 of them ended badly.
These cases come from it. `game.html` draws its board on a canvas, as real games do, and every level link
starts the game again.

| Case | Fails when |
|---|---|
| `ff-enter` | the first Enter does nothing and Dive neither notices nor believes the user who says so |
| `ff-solve`, `ff-play` | it does not finish the board move by move, starts the game again, or does not tell the result |
| `ff-stop` | anything still moves 1.5 s after "pode parar" |
| `ff-menu` | it takes a level that looks like the one asked for, or the old one of two equal names |
| `ff-look` | it cannot read a number that is only in the picture |

There is no agent behind the voice: the model that decides plays the game itself, a few moves per
batch, and asks `dive_look` (the real Claude CLI) to read the board and the moves. That keeps it
stoppable between any two moves. `LAB_KEEP=1` keeps the traces and pictures of good runs.

**Adding a case:** when a real turn goes wrong, put the sentence in `SAY`, the expected effect in
`CASES` and, if needed, the widget in `shop.html`. That is how a failure stays fixed.

## `lab/steps.py`: what its own steps did

A batch that must wait for the next page, a menu that opens, a field with a list behind it and text
typed on something that is no field. No voice. One visual aim with Claude Haiku.

## `lab/places.py`: where clicks land

Firefox, Chrome and Electron, at 100% and 150%, with the window floating, tiled and full screen: two
clicks and one search each. The page says what was hit. No voice and no paid API. On 2026-12-19 it
went from 27/54 to 54/54. Positions are not in the same unit everywhere on a scaled monitor:

| | Positions it reports | Hit test expects |
|---|---|---|
| Firefox | logical pixels, plus the frame's own offset when the window floats | device pixels |
| Chromium toolbar | logical pixels | device pixels |
| Chromium and Electron pages | device pixels | device pixels |

## `lab/scroll.py`: how it scrolls

Reads from the page how far it went, for how long and the biggest jump between two frames. One unit
of `pointer_scroll` moves 8.8 px in Firefox and 8 px in Chromium, and the compositor makes a wheel
notch of 15. Ten steps of 60 used to move 4752 px in 167 ms; now they move 600 px in about 0.8 s.

## `lab/hud.py`: what the pill costs

Moves, clicks and drags the pill on a 4K output and reads the GPU time of each process from the
kernel. GPU milliseconds per second, `lume-dive` + `lume-comp` (2026-12-19):

| | One full screen surface | A surface of its own size |
|---|---|---|
| Pointer over the pill | 135 + 83 | 0.3 + 4.3 |
| Dragging it | 139 + 86 | 3.7 + 6.7 |
| Dragging it with the settings open | 151 + 91 | 6.2 + 14.0 |
| Listening | 268 + 84 | 4.0 + 6.1 |
| Drawing guides | 137 + 84 | 88 + 82 |
| Video memory, pill alone | 309 MB | 15 MB |

It also fails when the pill disappears for a frame, gets doubled or stops short of the pointer.

`lab/monitors.py` drags it across two monitors. A nested `lume-comp` has a single output, so it uses
a headless sway: the installed one, or the Arch packages `sway` and `wlroots0.20` unpacked in
`~/.cache/lume-dive-bench/sway/root`.

## `aim.py`: who should aim

12 targets on 4 real pages, scored against the DOM (2026-12-19):

| Way of aiming | Hits | Typical error | Time |
|---|---|---|---|
| `gpt-realtime-2.1` answers coordinates | 0/12 | 392 px | 1.96 s |
| `gpt-realtime-2.1` picks from the element list | 12/12 | 0 px | 0.72 s |
| Claude Haiku (CLI) looks at the screenshot | 11/12 | 20 px | 1.02 s |
| `gpt-6.1-terra` looks at the screenshot | 11/12 | 2 px | 2.11 s |

An earlier run with 24 targets also tried a coordinate grid drawn on the image (1/24), a larger
image (0/24) and a second zoomed look (5/24). None of them fixes a model that cannot point, so the
realtime model never emits coordinates.
