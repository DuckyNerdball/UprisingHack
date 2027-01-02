# Slow frames

A recorder that is off by default. It says what a slow frame did: which kind of work took the time, its longest single
operations and the frames before it. It is built into the port and `kiutrace`.

```sh
KIU_SLOW_FRAMES=20 KIU_SLOW_FRAMES_FILE=slow.jsonl ./UprisingHack
```

- `KIU_SLOW_FRAMES` is the limit in ms. A frame that works longer is written. At `0` every frame is.
- `KIU_SLOW_FRAMES_FILE` is where to, `slow-frames.jsonl` in the working directory without it. Lines are added to it.

In the port a frame goes from the end of one of the game's frames to the end of the next, so what the window does
between them counts. With V-Sync that includes the wait for the display, so set the limit above a refresh. A pause, a
menu over the game and time slept on purpose don't count.

## A slow frame

One line of JSON with `"event":"slow"`:

| Field | Meaning |
| --- | --- |
| `frame`, `at_s` | the game's frame since it started, and seconds since the recorder did |
| `work_ms`, `length_ms` | how long it worked, and with what it slept |
| `kinds` | ms and count of each kind of work, without the work inside it, so they add up to `length_ms` |
| `longest` | the longest operations over 0.2 ms: kind, `at` and `detail` (below), ms, and when in the frame each began |
| `before_ms` | the lengths of up to 120 frames before it, oldest first |
| `before` | the kinds of the last 8 of those, newest first |
| `unreported` | slow frames left out since the last line: after 30 in a row, one a second is written |
| `context` | chapter and part, whether a battle is played, the variable step, the CPU's place, totals, and each thread with its state and place |

| Kind | `at` | `detail` |
| --- | --- | --- |
| `compiled` | where recompiled code was entered | where it stopped |
| `interpreted` | the instruction's address | |
| `hook` | the hook's USA address | |
| `syscall` | its number | |
| `service` | the command header | the first four letters of the service's name |
| `file` | bytes | 1 for a write |
| `audio`, `frame_end` | | |
| `gpu_commands` | the list's physical address | bytes |
| `pipeline` | 0 compiled, 1 looked up | pipelines before it |
| `gpu_transfer` | 0 copy, 2 fill, 3 display transfer, 4 texture copy | the request's third word |
| `gpu_wait` | 0 for the renderer's work, 1 for the presenter's, 2 handing work over, 3 for the native renderer's last picture | |
| `probe` | `kiu_live::watch::Part`: 1 sites, 2 models, 3 materials, 4 lists, 5 sync, 6 textures, 7 adapter | |
| `render` | the screen, or inside one 10 for new meshes and textures and 11 for pipelines and effects that were not ready (hex) | how many were new, for 10 and 11 |
| `present`, `sleep` | | |
| `display_wait` | 0 for an image, 1 to queue it, 2 for the picture before it to be shown | |
| `other` | the rest: the scheduler and the frontend | |

`compiled` with a long entry and no long call inside it is the game's own work. To see which functions, sample them
(below).

## A stuck frame

A frame that runs for a second is written while it runs, and again each second, with `"event":"stuck"`, `for_ms` and
the kind, `at` and `detail` of what runs now. So a hang leaves its cause in the file even if the game is killed.

## Reproducing one

1. `context` gives the chapter and part, and `frame` when. `debugwarp` in `kiutrace` or the Debug window goes there.
2. `ZAKURO_RECORD=<file>` writes a run's input and `ZAKURO_REPLAY=<file>` plays it back.
3. `kiu/scripts/stress.py` plays saved states and chapters with input made from a seed, with the recorder on. See
   [stress testing](stress-testing.md).
4. A first run differs from the next: the driver and the port keep compiled pipelines, and the system keeps the dump's
   pages. `stress.py` starts each case without pipelines unless told otherwise.

## Which functions the time goes to

In a `kiutrace` script, `sample on` samples the game thread's CPU time every ms and `sample <file>` writes it out.
From `kiu/`, `python3 scripts/cpu_profile.py trace/out/<file>` names the functions. The game's are `f_<address>`. It
needs Linux on x86-64. `sample slow` keeps only the samples of the frames of `pace` that were slow.

## Cost

Off, each marked operation reads one flag. On, it reads the clock twice, about 2,000 times a frame in a battle.
