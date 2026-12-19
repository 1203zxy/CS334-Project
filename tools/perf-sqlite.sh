#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
export OSTD_TRIAL_PERF=1 OSTD_TRIAL_TRACE=0 PYTHONDONTWRITEBYTECODE=1
case ${1:-} in
    ramfs|ext4)
        scripts/build.sh
        exec python3 tests/final_apps.py "$1"
        ;;
    *) echo '用法：bash tools/perf-sqlite.sh ramfs|ext4' >&2; exit 2 ;;
esac
