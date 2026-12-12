#!/usr/bin/env bash
# Apply only to the AOSP ART inputs we built. Never edit installed Android files.
set -euo pipefail

if [[ $# != 1 && ( $# != 2 || $2 != --reverse ) ]]; then
    echo "Usage: $0 PATH_TO_ART_SOURCES [--reverse]" >&2
    exit 2
fi
recipe=$(cd -- "$(dirname -- "$0")" && pwd)
cd -- "$1"

before=$recipe/android-13.0.0_r75.sha256
after=$recipe/typed-jni.sha256
opts=()
if [[ ${2-} == --reverse ]]; then
    opts+=(--reverse)
    before=$recipe/typed-jni.sha256
    after=$recipe/android-13.0.0_r75.sha256
fi
if sha256sum --status --strict --check "$after"; then
    exit 0
fi
sha256sum --strict --check "$before"
git apply --check "${opts[@]}" "$recipe/typed-jni.patch"
git apply "${opts[@]}" "$recipe/typed-jni.patch"
sha256sum --strict --check "$after"
