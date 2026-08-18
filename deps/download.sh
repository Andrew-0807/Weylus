#!/usr/bin/env bash

set -ex

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/refs.sh"
source "$SCRIPT_DIR/hashes.sh"

clone_at_commit() {
    local url="$1" dir="$2" commit="$3"
    if [ ! -d "$dir" ]; then
        git clone --filter=blob:none "$url" "$dir"
        git -C "$dir" checkout "$commit"
    fi
}

clone_at_commit "$X264_URL" x264 "$X264_COMMIT"
clone_at_commit "$FFMPEG_URL" ffmpeg "$FFMPEG_COMMIT"

if [ "$TARGET_OS" == "linux" ]; then
    clone_at_commit "$NV_CODEC_URL" nv-codec-headers "$NV_CODEC_COMMIT"
    clone_at_commit "$LIBVA_URL" libva "$LIBVA_COMMIT"
fi
if [ "$TARGET_OS" == "windows" ]; then
    clone_at_commit "$NV_CODEC_URL" nv-codec-headers "$NV_CODEC_COMMIT"
fi

if [ "$TARGET_OS" == "windows" ] && [ "$HOST_OS" == "windows" ]; then
    cd ffmpeg
    # Apply each Windows patch only if it still applies to the pinned ffmpeg
    # revision. Upstream sometimes adopts a fix natively (e.g. n8.0 ships native
    # RESPONSE_FILES support, making command_limit.patch obsolete), which would
    # otherwise abort the build on a "patch does not apply" error after a dep bump.
    for p in command_limit awk; do
        if git apply --check "../$p.patch" 2>/dev/null; then
            git apply "../$p.patch"
            echo "applied $p.patch"
        elif git apply --check --reverse "../$p.patch" 2>/dev/null; then
            echo "$p.patch already applied"
        else
            if [ "$p" == "awk" ]; then
                echo "ERROR: Failed to apply mandatory patch $p.patch" >&2
                exit 1
            else
                echo "skipping $p.patch (obsolete for this ffmpeg revision)"
            fi
        fi
    done
fi




