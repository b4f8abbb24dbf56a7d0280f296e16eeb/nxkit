#!/bin/sh
# Check the game files the UIKit entry point consumes. The fixture has no game code.
set -eu
src=$(cd "$(dirname "$0")" && pwd -P)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mac='Sample Game.app'
run=$mac/Contents/Resources/nxkit
mkdir -p "$run/modules" "$run/romfs" "$run/shaders" "$run/pipelines" "$run/save" device/shaders device/NxGame.framework
printf '{}' > "$run/game.json"
printf shared > "$run/modules/main.bin"
printf data > "$run/romfs/file"
printf mac > "$run/nxgame.dylib"
printf mac > "$run/shaders/entry.metallib"
printf mac-reflection > "$run/shaders/entry.json"
printf ios-reflection > device/shaders/entry.json
printf mac > "$run/pipelines/mac.mtl4archive"
printf shared > "$run/pipelines/shipped.list"
printf ios > device/NxGame.framework/NxGame
printf metadata > device/NxGame.framework/Info.plist
printf 'MTLB\001\000\002\000\010\000\000\202' > device/shaders/entry.metallib
printf ios > device/pipelines.mtl4archive
# Fixture producer records the inputs and device outputs together, before staging.
(
    cd "$run"
    shasum -a 256 game.json modules/main.bin romfs/file pipelines/shipped.list
) | sed 's/  /  nxkit\//' > input-hashes
(
    cd device
    shasum -a 256 shaders/entry.metallib shaders/entry.json pipelines.mtl4archive
) | sed 's/  /  nxkit\//' >> input-hashes
(
    cd device
    shasum -a 256 NxGame.framework/NxGame NxGame.framework/Info.plist
) | sed 's/  /  Frameworks\//' >> input-hashes
(
    cd "$run"
    shasum -a 256 game.json modules/main.bin nxgame.dylib shaders/entry.metallib shaders/entry.json
) | sed 's/  /  source\//' >> input-hashes
LC_ALL=C sort input-hashes > device/inputs.sha256
sh "$src/stage-game.sh" "$run" device staged
for file in game.json modules/main.bin romfs/file pipelines/shipped.list; do cmp "$run/$file" "staged/nxkit/$file"; done
for file in NxGame Info.plist; do cmp "device/NxGame.framework/$file" "staged/Frameworks/NxGame.framework/$file"; done
test ! -e staged/nxkit/nxgame.dylib
for file in shaders/entry.metallib shaders/entry.json pipelines.mtl4archive; do cmp "device/$file" "staged/nxkit/$file"; done
test ! -e staged/nxkit/pipelines/mac.mtl4archive
test ! -e staged/nxkit/save
printf changed >> "$run/shaders/entry.json"
if sh "$src/stage-game.sh" "$run" device changed-source >log 2>&1; then exit 1; fi
grep -q 'inputs.sha256' log
printf mac-reflection > "$run/shaders/entry.json"
printf other > "$run/romfs/file"
if sh "$src/stage-game.sh" "$run" device changed-romfs >log 2>&1; then exit 1; fi
grep -q 'inputs.sha256' log
printf data > "$run/romfs/file"
printf different >> device/shaders/entry.metallib
if sh "$src/stage-game.sh" "$run" device mixed >log 2>&1; then exit 1; fi
grep -q 'inputs.sha256' log
cp "$run/shaders/entry.metallib" device/shaders/entry.metallib
if sh "$src/stage-game.sh" "$run" device wrong-platform 2>/dev/null; then exit 1; fi
rm device/shaders/entry.metallib
if sh "$src/stage-game.sh" "$run" device incomplete 2>/dev/null; then exit 1; fi
touch "$mac/Contents/Info.plist"
if "$src/package.sh" "$mac" missing.a device missing.ipa > log 2>&1; then exit 1; fi
grep -q 'missing iOS device host archive' log
test ! -e missing.ipa
if ! command -v xcrun >/dev/null; then
    if sh "$src/build-assets.sh" "$mac" produced >log 2>&1; then exit 1; fi
    grep -q 'iPhoneOS SDK' log
    test ! -e produced
    if sh "$src/build-ipa.sh" "$mac" complete.ipa >log 2>&1; then exit 1; fi
    grep -q 'iPhoneOS SDK' log
    test ! -e complete.ipa
    touch fixture.a
    if "$src/package.sh" "$mac" fixture.a device missing.ipa > log 2>&1; then exit 1; fi
    grep -q 'iPhoneOS SDK is required' log
    if sh "$src/link-host.sh" fixture.a standalone-host > log 2>&1; then exit 1; fi
    grep -q 'iPhoneOS SDK is required' log
    test ! -e standalone-host
    test ! -e missing.ipa
fi

# Record the production clang arguments without building an executable.
mkdir link-tools
cat > link-tools/xcrun <<'SH'
#!/bin/sh
set -eu
test "$1" = --sdk && test "$2" = iphoneos || exit 1
case "$3" in
    --show-sdk-path) printf '%s\n' "$PWD/sdk" ;;
    clang) shift 3; printf '%s\n' "$@" > link-args; exit 23 ;;
    *) exit 1 ;;
esac
SH
chmod +x link-tools/xcrun
touch link-input.a
status=0
PATH="$PWD/link-tools:$PATH" sh "$src/link-host.sh" link-input.a link-output || status=$?
test "$status" = 23
awk 'prev == "-framework" && $0 == "CoreGraphics" { found = 1 } { prev = $0 } END { exit !found }' link-args
test ! -e link-output

# Run the wrapper beside a fixture packager, with a fixture nxb on PATH.
mkdir wrapper
cp "$src/build-game-ipa.sh" wrapper/
cat > wrapper/nxb <<'SH'
#!/bin/sh
set -eu
test "$NXB_KEEP_MSL" = 1
test "$#" -eq 7
test "$1" = build
test "$2" = -o
test "$4" = 'game folder'
test "$5" = -k
test "$6" = 'key file'
test "$7" = --auto-analyze
test "${3##*/}" = 'Output Game.app'
printf '%s\n' "$3" > app-path
mkdir "$3"
touch "$3/prepared"
[ "$stage" != prepare ] || exit 21
SH
chmod +x wrapper/nxb
cat > wrapper/build-ipa.sh <<'SH'
#!/bin/sh
set -eu
touch packager-called
test "$NXB_KEEP_MSL" = 0
test "$#" -eq 2
test "$1" = "$(cat app-path)"
test -f "$1/prepared"
test "$2" = "$(pwd -P)/Output Game.ipa"
[ "$stage" != package ] || exit 22
printf 'packaged\n' > "$2"
SH
for stage in prepare package success; do
    status=0
    PATH="$PWD/wrapper:$PATH" NXB_KEEP_MSL=0 stage="$stage" \
        sh wrapper/build-game-ipa.sh 'Output Game.ipa' 'game folder' -k 'key file' --auto-analyze || status=$?
    test ! -e "$(dirname "$(cat app-path)")"
    case "$stage" in
        prepare) test "$status" = 21; test ! -e packager-called ;;
        package) test "$status" = 22; test -f packager-called ;;
        success) test "$status" = 0; test "$(cat 'Output Game.ipa')" = packaged ;;
    esac
done
