#!/bin/sh
# Use the .app produced by nxb build (with --auto-analyze for a title without a
# module). Supply the matching iPhoneOS nxkit runtime archive, guest dylib and
# Metal files. The archive must export the two runtime calls declared in Game.m.
# Optional trailing arguments are the archive's native clang link dependencies.
set -eu
fail() { echo "ios-package: $*" >&2; exit 1; }
if [ "$#" -lt 4 ]; then
    echo "usage: $0 Game.app libnxkit_host.a ios-game-files output.ipa [native link flags...]" >&2
    exit 2
fi
mac=$(cd "$1" && pwd -P)
case "$mac" in *.app) ;; *) fail "expected the .app from nxb build";; esac
run=$mac/Contents/Resources/nxkit
host=$(cd "$(dirname "$2")" && pwd -P)/$(basename "$2")
device=$(cd "$3" && pwd -P)
outdir=$(cd "$(dirname "$4")" && pwd -P)
out=$outdir/$(basename "$4")
shift 4
case "$out" in *.ipa) ;; *) fail "output must end in .ipa";; esac
case "$outdir/" in "$mac/"*|"$device/"*) fail "place the output outside the inputs";; esac
[ ! -e "$out" ] && [ ! -L "$out" ] || fail "output already exists: $out"
[ -f "$mac/Contents/Info.plist" ] && [ -f "$run/game.json" ] || fail "expected an nxb app with one game"
[ -f "$host" ] || fail "missing iPhoneOS host archive: $host"
guest=$device/nxgame.dylib
[ -f "$guest" ] || fail "missing iPhoneOS guest library: $guest"
bad=$(find "$run" "$device" ! -type f ! -type d -print)
[ -z "$bad" ] || fail "expected regular files and directories: $bad"
command -v xcrun >/dev/null || fail "Xcode with the iPhoneOS SDK is required to link the UIKit host"
sdk=$(xcrun --sdk iphoneos --show-sdk-path)
src=$(cd "$(dirname "$0")" && pwd -P)
[ "$(plutil -extract CFBundleExecutable raw -o - "$mac/Contents/Info.plist")" = nxkit-host ] || fail "expected nxkit-host"
[ "$(plutil -extract dylib raw -o - "$run/game.json")" = nxgame.dylib ] || fail "unexpected game library path"

# The Mac link stage derives the guest UUID from the ordered module build IDs.
uuid() { xcrun dwarfdump --uuid "$1" | awk '$3 == "(arm64)" {print $2}'; }
mac_uuid=$(uuid "$run/nxgame.dylib")
[ -n "$mac_uuid" ] && [ "$mac_uuid" = "$(uuid "$guest")" ] || fail "guest module build IDs differ"
build=$(xcrun vtool -arch arm64 -show-build "$guest")
printf '%s\n' "$build" | grep -Eq '^[[:space:]]*platform[[:space:]]+IOS[[:space:]]*$' || fail "expected an arm64 iPhoneOS guest"
printf '%s\n' "$build" | awk '
    $1 == "minos" && ($2 + 0 < 26 || $2 ~ /^26([.]0)*$/) { ok = 1 }
    END { exit !ok }
' || fail "guest requires a later iOS version"
header=$(xcrun otool -arch arm64 -hv "$guest")
printf '%s\n' "$header" | grep -qw DYLIB || fail "expected a guest dylib"
commands=$(xcrun otool -arch arm64 -l "$guest")
printf '%s\n' "$commands" | grep -Eq '^[[:space:]]*segname __NX_HEAP$' || fail "guest has no __NX_HEAP reservation"
if printf '%s\n' "$commands" | grep -qw LC_CODE_SIGNATURE; then fail "supply the unsigned device guest"; fi

work=$(mktemp -d "$outdir/.nxkit-ipa.XXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM
app=$work/Payload/$(basename "$mac")
mkdir -p "$app"
cp "$src/Info.plist" "$app/Info.plist"
for key in CFBundleExecutable CFBundleIdentifier CFBundleName CFBundleDisplayName CFBundlePackageType \
           CFBundleInfoDictionaryVersion CFBundleVersion CFBundleShortVersionString; do
    value=$(plutil -extract "$key" raw -expect string -o - "$mac/Contents/Info.plist")
    plutil -insert "$key" -string "$value" "$app/Info.plist"
done
xcrun --sdk iphoneos clang -target arm64-apple-ios26.0 -isysroot "$sdk" -fobjc-arc -O2 \
    "$src/Game.m" "$host" "$@" -framework UIKit -framework QuartzCore -framework Foundation \
    -Wl,-no_adhoc_codesign -o "$app/nxkit-host"
sh "$src/stage-game.sh" "$run" "$device" "$app/nxkit"
(cd "$work" && zip -q -X -r archive.ipa Payload)
unzip -tq "$work/archive.ipa"
ln "$work/archive.ipa" "$out"
shasum -a 256 "$out"
