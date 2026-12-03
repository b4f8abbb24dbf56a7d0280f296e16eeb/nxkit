#!/bin/sh
# Check the game files the UIKit entry point consumes. The fixture has no game code.
set -eu
src=$(cd "$(dirname "$0")" && pwd -P)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mac='Sample Game.app'
run=$mac/Contents/Resources/nxkit
mkdir -p "$run/modules" "$run/romfs" "$run/shaders" "$run/pipelines" "$run/save" device/shaders
printf '{}' > "$run/game.json"
printf shared > "$run/modules/main.bin"
printf data > "$run/romfs/file"
printf mac > "$run/nxgame.dylib"
printf mac > "$run/shaders/entry.metallib"
printf metadata > "$run/shaders/entry.json"
printf mac > "$run/pipelines/mac.mtl4archive"
printf ios > device/nxgame.dylib
printf 'MTLB\001\000\002\000\010\000\000\202' > device/shaders/entry.metallib
printf ios > device/pipelines.mtl4archive
sh "$src/stage-game.sh" "$run" device staged
for file in game.json modules/main.bin romfs/file shaders/entry.json; do cmp "$run/$file" "staged/$file"; done
for file in nxgame.dylib shaders/entry.metallib pipelines.mtl4archive; do cmp "device/$file" "staged/$file"; done
test ! -e staged/pipelines
test ! -e staged/save
cp "$run/shaders/entry.metallib" device/shaders/entry.metallib
if sh "$src/stage-game.sh" "$run" device wrong-platform 2>/dev/null; then exit 1; fi
rm device/shaders/entry.metallib
if sh "$src/stage-game.sh" "$run" device incomplete 2>/dev/null; then exit 1; fi
touch "$mac/Contents/Info.plist"
if "$src/package.sh" "$mac" missing.a device missing.ipa > log 2>&1; then exit 1; fi
grep -q 'missing iPhoneOS host archive' log
test ! -e missing.ipa
if ! command -v xcrun >/dev/null; then
    touch fixture.a
    if "$src/package.sh" "$mac" fixture.a device missing.ipa > log 2>&1; then exit 1; fi
    grep -q 'iPhoneOS SDK is required' log
    test ! -e missing.ipa
fi
