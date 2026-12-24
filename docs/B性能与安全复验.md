# SQLite 性能与存储复验（成员 B）

## 测量方法

基线为 `2b16e50f5f93a635bdef2e93965ab3f5bb971297`，优化版按内核 SHA-256 标识。[逐轮数据](SQLite性能样本.csv) 列出每轮计时、成功同步次数、内核和原始 result.json 摘要。每个版本的两种工况使用同一内核。计时来自课程脚本，未修改验收参数或通过条件。

- 宿主为 Intel Core Ultra 5 125H 上的 Linux 虚拟机，6 个虚拟 CPU、9.7 GiB 内存。使用隔离 Ubuntu 24.04.5 用户空间，QEMU 8.2.2、RISC-V GCC 13.3.0、Rust 1.99.0-nightly (87e5904f5)、cargo-osdk 0.19.0、strace 6.8。
- 每轮使用 QEMU virt、TCG 多线程、2 个 vCPU、512 MiB 内存。SQLite 3.54.1 保持 FULL，speedtest1 参数为 `--size 1 --testset main --verify --journal delete --cachesize 256`。Ext4 使用 writeback 和 strace，保留每次 FLUSH。
- 按[性能测量](主要文档/性能测量.md)在两个版本各执行以下命令。每次建立新镜像，先跑完基线再复测。VFS 为 speedtest1 自报的 TOTAL，墙钟取 Python 单调时钟测得的首轮 QEMU 运行时间，包含启动、校验和退出，另一次重启不计时。

```bash
for volume in ramfs ext4; do
    for round in 1 2 3 4 5; do
        bash tools/perf-sqlite.sh "$volume" || exit 1
    done
done
```

## 结果

单位为毫秒，每格为 5 轮中位数及最小至最大值。变化按中位数计算。

| 文件系统 | 指标 | 基线 | 优化后 | 变化 |
| --- | --- | ---: | ---: | ---: |
| RamFS | VFS | 453 (450–600) | 465 (404–493) | +2.6% |
| RamFS | 墙钟 | 1314 (1208–1553) | 1265 (1141–1432) | −3.7% |
| Ext4 | VFS | 31185 (27990–35432) | 2736 (2263–2905) | −91.2% |
| Ext4 | 墙钟 | 35140 (32283–39235) | 5717 (4878–6082) | −83.7% |

20 轮全部通过，每轮 32 个子项，校验值一致，数据库均为 68 页、7 张表。Ext4 的 10 轮均有 142 次宿主机镜像同步成功记录，重启使用的镜像与关机后的摘要相同，完整性检查均返回 `ok`。同步次数来自 strace，不能据此推断与 guest 系统调用一一对应。

Ext4 的两组 700 次主键查询改善明显，整数主键子项中位数由 7733 降至 167 ms，文本主键由 7007 降至 173 ms。额外使用同一初始镜像的两个副本和同一请求，开启 QEMU 的 `virtio_blk_handle_*` 跟踪，统计到读请求从 18698 次降至 69 次，写请求从 6880 次降至 860 次。两版都写了 6880 个扇区，校验结果相同。该诊断不计入正式样本。

RamFS 不经过磁盘缓存，两种计时变化方向相反且范围重叠，本轮未观察到稳定加速。

本机原始结果保存在 `results/stage6/{before,after}/{ramfs,ext4}-1…5/`，按脚本打印目录移入。基线预跑两次因临时副本位于工程下方，Cargo 重复读取链接配置，内核起止符号相同，启动失败。临时副本改为只继承一份配置后正常，失败记录保存在 `before/boot-failed*`，未计入样本。虚拟机负载有波动，基线期间还有一次构建和短回归，结果仅用于本机对照。

## 实现和边界

- [VirtIO-blk](../src/devices/mod.rs) 以 512 B 为单位，单次最多 4096 B。检查空请求、非整扇区、超过上限、扇区加法溢出和设备末尾越界。[队列](../src/devices/virtio.rs) 的前 1024 B 留给描述符和环，数据区仍在原来的两页 DMA 内。
- [BlockIo](../src/drivers/blk.rs) 将连续的 8 个扇区合并成一次请求。每个挂载最多缓存 256 个对齐的 4 KiB 块，数据上限 1 MiB。写前使所有相交缓存失效，设备确认成功后才缓存完整块，部分写下次从设备重读。缓存依赖本挂载独占镜像。同步仍走文件系统、日志和设备 FLUSH。
- [文件锁](../src/fs/locks.rs) 合并同一进程同类型的相邻或重叠锁，转换和解锁时保留未覆盖的两端。只有释放或降级才需要唤醒等待者。[路径读取](../src/syscall/exec.rs) 每次最多复制 64 B，限制在当前页和长度上限内。

## 回归方法

```bash
scripts/build.sh
python3 tests/storage_stage6.py
python3 tests/fs_stage3.py
python3 tests/ramfs_regression.py
python3 tests/ext4_reboot.py
scripts/selftest.sh compat --group files
scripts/selftest.sh compat --group identity
scripts/selftest.sh compat --case abi
scripts/selftest.sh lab14
scripts/selftest.sh platform
scripts/selftest.sh apps --case sqlite
```

[存储回归](../tests/storage_stage6.py) 用 UID/GID 1000 执行[静态 RV64 程序](../tests/user/storage-stage6.c)。每轮在新建的 32 MiB Ext4 镜像中放入随机种子，在同一镜像重启。两次关机后均用 e2fsck 只读检查，并用 debugfs 逐字节核对四个文件。仅覆盖正常关机，对异常断电恢复不作结论。

| 检查 | 预期 | 实测 |
| --- | --- | --- |
| 无搜索权限的目录下创建文件，截断只读文件 | EACCES，原内容不变 | 两种文件系统通过 |
| 文件名跨页或终止符在页末，路径长达 4096 B | 合法名称可读，超长返回 ENAMETOOLONG | 两种文件系统通过 |
| 对只读描述符定位写入或申请写锁 | EBADF | 两种文件系统通过 |
| 同一进程锁定 [0,4) 和 [4,8)，子进程查询第 5 字节 | 返回完整 [0,8)，冲突加锁返回 EAGAIN | 基线在 RamFS 返回 [4,8) 后测试停止，修复后两种文件系统都返回 [0,8) 并拒绝冲突 |
| 关闭同一文件的重复描述符，再由子进程查询 | 原进程的记录锁已释放 | 两种文件系统通过 |
| 以斜杠结尾的文件路径删除，正常删除后读取原描述符 | ENOTDIR，正常删除后原描述符仍能读取，路径返回 ENOENT | 两种文件系统通过 |
| 从 Ext4 向 RamFS 重命名 | EXDEV，源文件保留 | 通过 |
| 追加两条 JSONL 测试记录后关机重启 | 数据逐字节一致，文件系统结构正常 | 两次启动和宿主检查通过 |

正式 SQLite 验收、14 项 files、5 项 identity、ABI、Lab14、单核与双核 platform 以及上列四项独立回归均通过。另用[公开验收](主要文档/公开验收.md)的 devices 用例检查共享 DMA 队列。首次块设备通过后，外端因无法读取 PID 1 的网络命名空间而退出。在单独的 PID 命名空间内为测试创建独立网络后，块设备读写、宿主同步和 TAP 64 字节往返全部通过。

本地 `results/stage6/B-stage6-evidence.zip` 汇集性能原始 JSON、日志、跟踪和回归记录，包含失败轮，不含磁盘和内核镜像。`results/` 由仓库忽略，单独保存这个文件即可保留证据。压缩包内 `regress/devices-retry` 为设备复验，`regress/storage-before` 与 `regress/storage_stage6` 对照锁修复前后的结果。

## pi-rs 联调边界

独立回归在 `/disk/tests` 读取 seed.txt，写入 result.txt，调用课程提供的 `/bin/sh` 实际执行 cat 和重定向生成 child.txt。它在 `/disk/course/session.jsonl` 追加测试记录，只验证存储语义。

另按[公开验收](主要文档/公开验收.md)的 pi-rs 用例在隔离 TAP 下运行，普通用户执行 `scripts/selftest.sh apps --case pi-rs --tap finaltap`。模型服务输出 `model ready`，guest 返回 `load_error Unsupported`，用例状态为 `not_implemented`。固定 pi-rs 是 RV64 ET_DYN，要求 `/lib/ld-linux-riscv64-lp64d.so.1`，[当前入口](../src/user.rs) 只接受 ET_EXEC。需合入 A 的动态加载及 C 的网络支持后复跑。7 次模型请求、6 次工具调用、真实会话及重启后导出 restored.html 均待联调。
