#!/usr/bin/env bash
# Plays from a save state with the native renderer's picture in a window. See docs/reconstruction/r5-live.md.
#   scripts/play_live.sh STATE [auto|native|game] [below|right|corner|hidden]
# The game runs in a data folder of its own, so the save and settings of the port are never touched.
set -euo pipefail
state=$(realpath "${1:?usage: play_live.sh STATE [auto|native|game] [below|right|corner|hidden]}")
view=${2:-auto}
layout=${3:-below}
cd "$(dirname "$0")/.."
out=trace/reconstruction/live
mkdir -p "$out/data"
# a script cannot name a path with spaces
ln -sfn "$state" "$out/play.state"
printf 'load %s\nplay 0 - %s %s\n' "$out/play.state" "$view" "$layout" >"$out/play.script"
# the game's recompiled code, made by the port at its first start; without it the game is interpreted, which is far too slow
lib=${KIUTRACE_LIB:-$HOME/.local/share/3dsrecomp/0004000000030100.so}
if [[ -f $lib ]]; then
    export KIUTRACE_LIB=$lib
else
    echo "no recompiled code at $lib, so the game will be slow" >&2
fi
export KIUTRACE_SCALE=${KIUTRACE_SCALE:-1} KIUTRACE_DATA_DIR=$PWD/$out/data ZAKURO_SHADE_AHEAD=0
exec cargo run --release --locked -p kiutrace --bin kiutrace -- "${KIU_ROM:-dumps/kiu.cci}" "$out/play.script" "$out"
