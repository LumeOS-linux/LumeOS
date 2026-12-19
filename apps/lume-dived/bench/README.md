# Lume Dive benches

Two gates that run without touching the user's session. Run them before shipping a change to
`lume-dived` or to the Dive part of `lume-comp`.

| Question | Command | Time |
|---|---|---|
| Does a spoken request still do the right thing, fast enough? | `lab/run.py` | ~30 s |
| Which model can point at things? | `aim.py capture`, then `aim.py coords elements haiku terra` | ~1 min |

Both call paid APIs (short requests) with the keys Dive already uses. Keys are read from their
files and never printed or stored.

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

The Electron cases use the system Electron and are skipped when there is none. They exist because
Electron answers hit tests with an empty host view, which once made every button look covered.

Compositors without `dive_*` IPC run through the app's own actions and `wtype`; the case that needs
a real pointer is skipped there.

**Adding a case:** when a real turn goes wrong, put the sentence in `SAY`, the expected effect in
`CASES` and, if needed, the widget in `shop.html`. That is how a failure stays fixed.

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
