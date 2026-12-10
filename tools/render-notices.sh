#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "$0")/.."
cargo about generate --locked --fail --config packaging/licenses.toml packaging/licenses.hbs |
    python3 -c 'import sys; print("\n".join(line.rstrip() for line in sys.stdin).rstrip())'
