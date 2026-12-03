#!/bin/sh
# Stage nxb's run folder in the new, private app directory of package.sh.
set -eu
run=$1
device=$2
dest=$3
mkdir "$dest"
for item in "$run"/*; do
    case ${item##*/} in
        nxgame.dylib|shaders|pipelines|pipelines.mtl4archive|save) continue ;;
    esac
    cp -R "$item" "$dest/"
done
cp "$device/nxgame.dylib" "$dest/"
if [ -d "$run/shaders" ]; then
    # nxb's reflection and lookup tables stay with the rewritten game modules.
    # Only the libraries change target. Take exactly the names that nxb built.
    mkdir "$dest/shaders"
    for item in "$run/shaders"/*; do
        [ -f "$item" ] || continue
        case "$item" in
            *.metallib)
                item=$device/shaders/${item##*/}
                # MTLB platform 0x0001 and OS 0x82, as in air-lib::Header.
                header=$(od -An -N12 -tx1 "$item" | tr -d '[:space:]')
                case "$header" in 4d544c420100??????????82) ;;
                    *) echo "expected iOS Metal library: $item" >&2; exit 1 ;;
                esac
                ;;
        esac
        cp "$item" "$dest/shaders/"
    done
fi
# Pipeline archives are optional. Device-specific archives come from the same
# nxb archive layout as the Mac: a single file or indexed shards.
for name in pipelines pipelines.mtl4archive; do
    if [ -e "$device/$name" ]; then cp -R "$device/$name" "$dest/"; fi
done
