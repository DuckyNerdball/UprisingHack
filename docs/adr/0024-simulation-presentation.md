# 24. Split simulation and presentation clocks

Accepted target. [ADR 0016](0016-high-refresh-mode-by-a-variable-step-on-by-default.md) remains the shipping policy. [ADR 0006](0006-high-refresh-mode-by-presenter-interpolation.md) stays superseded.

The native simulation will publish immutable snapshots at an independently tested cadence. Presentation can interpolate poses, transforms and camera state without advancing gameplay. Audio consumes timestamped events once. Session timing is part of multiplayer compatibility.

The cost is retained snapshots and possible input latency. Measure both before switching defaults. A regression in gameplay, audio, latency or match agreement keeps the original path active. See [simulation](../reconstruction/simulation.md).
