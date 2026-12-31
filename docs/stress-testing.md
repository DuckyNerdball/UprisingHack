# Stress testing

`kiu/scripts/stress.py` plays the game without a window, with input made from a seed, and reports long frames, memory
and stops. The same seed, states and build do the same work each time.

```sh
# from kiu/, with a folder of saved states and the recompiled library
python3 scripts/stress.py list
python3 scripts/stress.py run combat warps --states <folder> --library <0004000000030100.so>
python3 scripts/stress.py report trace/stress/<run>
python3 scripts/stress.py compare trace/stress/<before> trace/stress/<after>
```

| Scenario | What it does |
| --- | --- |
| `combat` | plays each state on, aiming, moving, firing, dodging and using powers |
| `warps` | enters every part of every chapter by a debug warp, and plays its loading and start |
| `rapid` | warps every 10 seconds, in a shuffled order, in one process |
| `reloads` | loads the states one after another every 2 seconds, in one process |
| `pauses` | opens and closes the pause menu |
| `menus` | goes through menus from each saved state, which should be in one, with random buttons and touches |
| `rates` | plays a state at 30 to 240 Hz, and with the rate changing twice a second |

The first state must be in a battle, as warps start there. `--seconds` is the game's time for each part of a scenario.
Invincibility and full health are on, so a run doesn't end early. A quick check takes about a minute; for leaks and rare stalls use
`rapid` and `reloads` with `--seconds 900`.

## Reading the report

- **battle** frames are apart from **loading, menus**, which also has cutscenes and pauses.
- Times are the game's, the probe's and drawing's, **without GPU waits**, which have a line of their own. Another
  program on the GPU changes those. The report says when one used it.
- Frames don't keep a pace, so times are how long the work takes, not how often a frame would be late.
- `--jobs` runs cases at once. It is quicker, but each case is slower. Use one job to compare times.
- Each case starts without compiled pipelines, as a player's first run does. `--cache <folder>` keeps them. For the driver's own cache, set `MESA_SHADER_CACHE_DISABLE=true` as well.
- `slow-frames.jsonl` in each case's folder says what its long frames did. See [slow frames](slow-frames.md).
- Memory `a -> b` goes from a quarter of the way in to the end. A leak keeps growing in a longer run.
- The exit code is 1 if a case crashed, hung or stopped.

- `--probing native` draws as the game's window does. `KIU_NATIVE_SCALE`, `_AA`, `_AO`, `_SHADOWS` (`rt` or a size),
  `_RT_REFL`, `_AF`, `_LOD_BIAS` and `_HDR` set the effects, which are off without them. Drawing over 20 ms is in `run.log` by
  stage.
- `KIU_NATIVE_ONLY=1` with `--probing probe` finds every picture the native renderer refuses and draws none of them, so it is fast
  and doesn't need a free graphics card. The same seed refuses the same pictures. `KIUTRACE_KEEP_REFUSED=1` also keeps a saved
  state and both screens at the first refusal of each kind, in the case's `out` folder.
- `menus` needs `--data` with a save, as many menus fail to load without one. `--top-menus` has the port's menus on the top screen
  as players see them. Without it they are the console's.
- `memory.csv` in each case's folder has the memory twice a second.
- `--sample slow` or `--sample all` samples which functions the CPU time went to, for `cpu_profile.py`.
- **Compile nothing meanwhile.** A build on all cores made frames of 100 to 200 ms that were not the game's.

`rate_check.py` plays a state at several refresh rates and compares the game's clocks with the time passed.

The script copies the data folder and links the library, so saves, states and hints stay as they are.
