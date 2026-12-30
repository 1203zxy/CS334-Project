# 从提交包到应用演示

## 恢复和环境

在 Linux 普通用户环境操作。源码包中 HEAD.txt 指定提交，source/ 便于查阅，实际复验建议从 history.bundle 克隆以恢复可执行位。把第一个变量换成实际 ZIP 绝对路径。选择工程外目录，避免父级 Cargo 配置重复生效。

```bash
set -eu
archive=/绝对路径/提交.zip
check=$(mktemp -d)
python3 -m zipfile -e "$archive" "$check"
git clone "$check/history.bundle" "$check/recovered"
cd "$check/recovered"
test "$(git rev-parse HEAD)" = "$(cat "$check/HEAD.txt")"
git bundle verify "$check/history.bundle"
git status --short --branch
```

按[环境与测试](主要文档/环境与测试.md)安装 Ubuntu 24.04 的固定 QEMU、OpenSBI、交叉 GCC 与 libc、Python 3.11+、e2fsprogs、strace、dtc、iproute2、ApacheBench，另需 curl、patch 和 shasum。核对 [versions.json](../versions.json)。需准备独立 ab 工具包时使用 `bash scripts/prepare-benchmark-tools.sh /绝对路径/ab-kit`。离线构建须预置已校验的 .deps/asterinas-0.19.0.tar.gz、Rust 工具链和 Cargo 缓存，再设置 CARGO_NET_OFFLINE=true。不要复用指向旧工程的启动器。

```bash
rustup toolchain install nightly-2026-07-21 --profile minimal \
  --component rust-src,llvm-tools-preview --target riscv64imac-unknown-none-elf
cargo +nightly-2026-07-21 install cargo-osdk --version '=0.19.0' --locked
scripts/check-env.sh
scripts/prepare.sh
scripts/build.sh
```

## 自测

先构建再运行独立探针。RamFS 和 fs_stage3 使用固定日志名，重复运行前另存原日志。各公开命令会打印新的结果目录。以顶层 status、cases 和串口为准，检查各轮 kernel_sha256 与 source_sha256，验收中不修改源码或文档。

```bash
set -e
for suite in lab14 platform compat threads; do scripts/selftest.sh "$suite"; done
for app in busybox sqlite; do scripts/selftest.sh apps --case "$app"; done
for probe in ramfs_regression fs_stage3 storage_stage6 ext4_reboot events_probe ipc_probe; do
    python3 "tests/$probe.py"
done
```

以下命令由有权限的管理员准备隔离 TAP，应用在普通账户执行。设备测试与网络应用分别建网。外端为 192.0.2.1/30，来宾为 192.0.2.2。自备 ab 时按环境说明传入 LAB14_AB 和 LD_LIBRARY_PATH。

```bash
sudo bash tools/with-private-tap.sh "$(id -un)" "$PWD" "$PWD/tests/tap_peer.py"
for app in nginx pi-rs; do
    sudo bash tools/network-apps.sh "$(id -un)" "$PWD" "$PWD/resources" "$app"
done
```

## 性能与演示

正式测量在功能验收后单独串行执行。每轮保留 result.json、串口、事件、宿主同步日志和版本摘要。失败轮另存，不纳入有效五轮。nginx 由 C 按[性能测量](主要文档/性能测量.md)复现。

```bash
for volume in ramfs ext4; do
    for i in 1 2 3 4 5; do bash tools/perf-sqlite.sh "$volume" || exit 1; done
done
```

三人演示先用 `bash tools/busybox-console.sh` 输入 pwd、ls 和 exit，再展示 SQLite、nginx 和 pi-rs 运行结果。B 负责约 90 秒。

1. 前 25 秒运行 `python3 tests/storage_stage6.py`，说明 5 次启动共用一个新镜像，展示 coordination.log 的两行通过记录。两条线程写入共享文件，在同一目录发布并移除各自的文件。
2. 接下来的 30 秒展示同一轮 group.log、other.log、read.fsck，解释为何 0604 的同组用户无法使用其他用户的读权限。打开 SQLite 结果的 ext4/restart.log，指出重启完整性校验。
3. 最后 35 秒展示 [性能表](B存储报告.md)，用历史五轮中位数说明读请求合并与缓存的影响，说明 FULL 同步未关闭。把 pi-rs 的文件与会话恢复结果交给 C 接续演示。若现场时间紧，直接展示相同提交预先归档的验收记录。

## 交付

团队定版后仅在干净、完整的仓库运行下列命令。若变更源码或内核，按影响重测，附新版本证据。正式交付另外附团队 PDF、验收结果及性能原始数据。归档方法见[提交与复验](主要文档/提交与复验.md)，依赖见[第三方来源](B第三方来源.md)。

```bash
out=$(mktemp -d ../CS334-submit.XXXXXX)
bash scripts/package-submission.sh "$out/提交-$(git rev-parse --short HEAD).zip"
sha256sum "$out"/*.zip
```
