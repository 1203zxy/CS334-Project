#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
exec scripts/selftest.sh platform --cpus "${1:-2}"
