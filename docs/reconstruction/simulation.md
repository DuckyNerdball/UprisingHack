# Simulation and presentation clocks

Keep the current variable-step path while measuring the native alternative. Begin single-player trials at fixed 60 updates per second against the existing baseline. Test higher rates separately. For multiplayer follow the [session rules](multiplayer.md).

## Proposed update loop

1. Timestamp input independently of presentation. Assign each edge to one simulation tick. Record that assignment for replay.
2. Advance authoritative state in fixed increments. Bound catch-up work and report stalls. Never silently skip simulation events to meet a display deadline.
3. Publish immutable tick-stamped snapshots and exactly-once audio events. Let the audio clock consume them without tying sound duration to presentation count.
4. Interpolate continuous transforms and skeletal poses between valid snapshots. Step discrete state at its event boundary. Reset on discontinuity. Optional generated frames consume presentation data only.

Compare the same input sequence at 60, 120 and 144 Hz and with irregular frame pacing. Check movement, aim, collisions, timers, dialogue sync, audio underruns, event counts and input latency. Include pauses, a forced stall and state restore. Hold the current default until the new path passes the [verification protocol](verification.md).
