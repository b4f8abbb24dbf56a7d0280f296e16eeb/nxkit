#!/bin/sh
# Stage nxb's run folder in the new, private app directory of package.sh.
set -eu
run=$1
device=$2
app=$3
dest=$app/nxkit
mkdir -p "$dest"
mkdir -p "$app/Frameworks/NxGame.framework"
cp "$device/NxGame.framework/NxGame" "$device/NxGame.framework/Info.plist" "$app/Frameworks/NxGame.framework/"
for item in "$run"/*; do
    case ${item##*/} in
        nxgame.dylib|shader-src|shaders|pipelines|pipelines.mtl4archive|save) continue ;;
    esac
    cp -R "$item" "$dest/"
done
cp -R "$device/shaders" "$dest/shaders"
for item in "$dest/shaders"/*.metallib; do
    header=$(od -An -N12 -tx1 "$item" | tr -d '[:space:]')
    case "$header" in 4d544c420100??????????82) ;;
        *) echo "expected iOS Metal library: $item" >&2; exit 1 ;;
    esac
done
# Pipeline archives are optional. Device-specific archives come from the same
# nxb archive layout as the Mac: a single file or indexed shards.
for name in pipelines pipelines.mtl4archive; do
    if [ -e "$device/$name" ]; then cp -R "$device/$name" "$dest/"; fi
done
# This title-resolved pipeline list comes from nxb's manifest and shaders on both platforms.
if [ -f "$run/pipelines/shipped.list" ]; then
    mkdir -p "$dest/pipelines"
    cp "$run/pipelines/shipped.list" "$dest/pipelines/shipped.list"
fi

# The device build supplies one sorted SHA-256 receipt for the rewritten modules,
# guest framework, shader metadata/libraries, and any pipeline archives it produced.
# Compute the comparison from the staged bytes, before package.sh adjusts the manifest path.
inventory=$(mktemp)
trap 'rm -f "$inventory"' EXIT
src=$(cd "$(dirname "$0")" && pwd -P)
sh "$src/receipt.sh" source "$run" > "$inventory"
sh "$src/receipt.sh" staged "$app" >> "$inventory"
LC_ALL=C sort -o "$inventory" "$inventory"
cmp -s "$device/inputs.sha256" "$inventory" || {
    echo "ios-package: staged game differs from the device build's inputs.sha256" >&2
    exit 1
}
