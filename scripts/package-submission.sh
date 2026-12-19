#!/usr/bin/env bash
set -euo pipefail
[[ $# == 1 ]] || { echo "用法：scripts/package-submission.sh /输出路径/提交.zip" >&2; exit 2; }
out=$(python3 -c 'from pathlib import Path; import sys; print(Path(sys.argv[1]).resolve())' "$1")
[[ $out == *.zip ]] || { echo "输出文件需要 .zip 后缀" >&2; exit 2; }
cd -- "$(dirname -- "$0")/.."
git rev-parse --verify HEAD >/dev/null
[[ "$(git rev-parse --is-shallow-repository)" == false ]] || { echo "请先补齐 Git 历史" >&2; exit 2; }
[[ -z "$(git status --porcelain)" ]] || { echo "请提交本次需要打包的源码及说明，并整理未跟踪文件" >&2; exit 2; }
[[ ! -e $out ]] || { echo "已有同名文件 $out" >&2; exit 2; }
temporary=$(mktemp -d "$(dirname -- "$out")/.ostd-submission.XXXXXX")
trap 'rm -rf -- "$temporary"' EXIT
git archive --format=zip --prefix=source/ HEAD > "$temporary/submission.zip"
git bundle create "$temporary/history.bundle" --branches --tags HEAD
git bundle verify "$temporary/history.bundle"
git rev-parse HEAD > "$temporary/HEAD.txt"
python3 - "$temporary" <<'PY'
import sys
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

folder = Path(sys.argv[1])
with ZipFile(folder / "submission.zip", "a", compression=ZIP_DEFLATED) as archive:
    for name in ("history.bundle", "HEAD.txt"):
        archive.write(folder / name, name)
with ZipFile(folder / "submission.zip") as archive:
    if archive.testzip() is not None:
        raise SystemExit("提交 ZIP 校验失败")
PY
mv -- "$temporary/submission.zip" "$out"
printf '提交文件 %s\n' "$out"
