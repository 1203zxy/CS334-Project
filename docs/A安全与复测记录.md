# A 安全与复测记录

本记录对应 A 负责的进程、内存、ELF、系统调用参数校验与进程资源回收，以及 A 作为集成人的跨组接口复核。基线为 `b7dc7bc`，工作分支为 `security/a-audit`。本轮结论基于代码审计、Windows 主机本地回归和 Linux VM 上的官方验收脚本；VM 环境与固定版本清单存在差异的地方在验证记录中单独标注，不作为正式 24.04 固定环境证据。

## 一、审计范围与方法

- 审计 A 直接维护的 `src/mm/`、`src/process/`、`src/syscall/` 中进程、内存、身份和杂项入口，重点检查用户指针、长度/偏移运算、权限位、fork/exec 状态复制、退出回收和阻塞上下文。
- 与 B、C 的边界只检查接口和明显的跨组风险，不替代 B/C 各自的安全检查：B 负责 VFS/RamFS/Ext4/文件锁/文件权限，C 负责线程、futex、网络与事件等待。
- 在 Windows 主机用 QEMU 做本地功能与攻击输入回归；Linux VM 已在安全分支上运行官方验收脚本，结果见第四节；不能沿用 `b7dc7bc` 的历史结果作为本轮修改后的证据。

## 二、发现与修复

| 编号 | 位置 | 问题与风险 | 处理 | 本地验证 |
|---|---|---|---|---|
| A-S1 | `src/syscall/mmap.rs`、`src/syscall/brk.rs` | `length` 页对齐加法和 `base + limit` 可能无符号溢出；`brk` 在越界/OOM 时直接 `unwrap` 触发内核 panic | 改用 `checked_add` 对齐并返回 `ENOMEM/EINVAL`；`brk` 越界或映射失败时保持原 break，返回当前 break | `security_check`：`mmap-overflow errno=12`、`mprotect-overflow errno=22`、`brk-hard ret=268435456` |
| A-S2 | `src/mm/mod.rs`、`src/process/mod.rs`、`src/process/elf.rs` | VMA/帧分配失败时多处 `unwrap`，fork 和 ELF 加载在内存压力下可能 panic，且错误无法回传用户态 | `MemorySpace::map/duplicate` 改为 `Result`；fork、ELF 加载、heap 扩展传播 `ENOMEM`；`Process::fork` 返回 `Result` | 构建通过；`ForkTest.PrivateMemory` 通过 |
| A-S3 | `src/mm/mod.rs`、`src/mm/fault.rs` | 共享文件映射在 unmap 时于关抢占的自旋锁内调用 `writeback`；Ext4 写回可能阻塞并 `yield_now`，在原子上下文会 panic | `unmap` 在持锁时只收集待写回的 `(handler, vaddr, frame, base)`，释放区域锁和抢占禁用后执行写回；文件映射采用 syscall 上下文预填充，避免页故障原子路径直接读磁盘 | 本地 RamFS 文件映射用例通过；VM 上 Ext4 文件映射（`MMapFileTest.Read`）随完整 compat 通过 |
| A-S4 | `src/syscall/prlimit.rs`、`src/syscall/uname.rs`、`src/syscall/wait4.rs` | `prlimit64`、`uname` 对用户指针直接 `writer(...).unwrap()`，非法指针导致 panic；`wait4` 忽略 `rusage` 指针，非法 rusage 指针会被静默忽略 | 改为 `copy_to_user` 并返回 `EFAULT`；`wait4` 在写 status/rusage 前恢复父进程地址空间，非法 rusage 指针返回 `EFAULT` | `security_check`：`prlimit-badptr errno=14`、`uname-badptr errno=14`、`wait4-badstatus errno=14` |
| A-S5 | `src/syscall/misc.rs` | `getrandom` 按用户传入 `len` 在内核分配缓冲区，巨大长度可造成内核内存耗尽；`flags` 未校验 | 限制 `len <= isize::MAX`、校验合法 flags，以 256 B 固定缓冲区分块填充并 `copy_to_user`；地址加法使用 checked | `getrandom-huge-badptr errno=14` |
| A-S6 | `src/syscall/mod.rs` | `readv` 的 iovec 数组地址 `iov + index*16` 和累计读出长度可能溢出，且 iov 计数缺少严格上限 | 计数上限 1024；地址和累计长度使用 `checked_add`，溢出返回 `EFAULT` | `readv-badptr errno=14`；构建通过 |
| A-S7 | `src/syscall/exec.rs`、`src/process/mod.rs` | 解释器路径未检查文件类型和执行权限；可执行镜像上限 16 MB 使动态 pi-rs 无法加载；fork/exec 身份信息需要确认继承 | 解释器要求普通文件且调用方有执行权限；镜像上限提高到 64 MB（仍限制最大分配）；fork 复制 `FsContext`（uid/gid/cwd/umask）和文件表，exec 继续使用当前凭据并关闭 CLOEXEC | 本地 `ExecTest.NoExecPerm`、`ExecTest.CloexecNormalFile`、`ExecTest.OneArgOneEnv` 通过；VM 完整 compat 的 process/identity/files 组通过；pi-rs 完整应用受 VM 环境限制未跑 |
| A-S8 | `src/syscall/clone.rs` | 线程 clone 参数未接受 `CLONE_DETACHED`，musl `pthread_create` 收到 `ENOSYS`，线程与 futex 用例回归失败 | 在接受标志集合中加入 `CLONE_DETACHED (0x400000)`，保留非法标志 `EINVAL/ENOSYS` 校验 | 本地 `PrivateAndSharedFutexTest.Wake1/WakeAll` 通过 |
| A-S9 | `src/syscall/misc.rs`、`src/syscall/mod.rs` | 身份修改系统调用（`setuid`、`setgid`、`seteuid`、`setegid`、`setreuid`、`setregid`）原先统一返回成功但未改变凭据，调用者会误以为切换成功 | 当前模型只有一个 uid/gid：请求与当前一致时返回成功，切换到其它 id 返回 `EPERM`；超过 u32 范围返回 `EINVAL`；`setfsuid/setfsgid` 返回当前 id（Linux 无权限时不改变并返回旧 id 的语义） | 本地 `security_check`：`setuid-other errno=1`、`setuid-same`、`setgid-other errno=1`、`setfsid-old`，最终 `SECURITY-CHECK OK` |

## 三、复核后确认的行为

### 1. 用户态内存访问与参数校验

- `copy_to_user`/`copy_from_user` 使用 `VmSpace` 的 writer/reader 并返回 `Result`，调用方不应再用 `unwrap`；A 直接维护的 `prlimit64`、`uname`、`wait4`、`mmap`、`munmap`、`getrandom`、`readv` 已按此处理。
- `mmap` 校验 `length != 0`、地址/偏移页对齐、`MAP_PRIVATE` 与 `MAP_SHARED` 互斥、权限位合法且拒绝 `PROT_WRITE | PROT_EXEC`；`mprotect` 对长度上限和页对齐做检查；`munmap` 检查地址对齐、长度非零及对齐溢出。
- `brk` 不再因越界或内存不足 panic；`heap` 的 `base/limit/current_end/mapped_end` 仍限制在预留范围内，`reset_to` 在 exec 后重置范围。

### 2. 页权限与映射生命周期

- `mprotect` 在 TLB 刷新后才更新 VMA 和已有 mapping 的权限；文件映射只允许在满足 fd 读写权限时建立（可写共享映射需要可写 fd）。
- `MemorySpace::duplicate` 对非共享 VMA 分配新物理帧，对共享 VMA 共享帧；fork 后的地址空间默认隔离，只有显式共享的映射才可跨进程观察写入。
- 共享文件映射的写回已移出自旋锁/关抢占段，避免 Ext4 阻塞 I/O 在原子上下文执行；该修复对 RamFS 无行为变化，VM 上的 `MMapFileTest.Read` 与完整 compat 已通过；Ext4 的完整应用级写回/重启一致性仍需 B 侧在其固定环境复验。

### 3. fork/exec 与授权

- `Process::fork` 复制文件表（`FileTable::duplicate`）、`FsContext`（凭据、工作目录、umask）和 VMA；CLOEXEC 在 exec 成功后统一关闭。
- 解释器和可执行文件都检查 `InodeType::File` 与执行权限；exec 后重置 heap、FPU、clear_tid，并替换地址空间。
- 多线程进程的 exec 被拒绝（`EBUSY`），避免留下共享旧地址空间的其他线程；这属于实现边界，报告时应说明。

### 4. 进程操作与退出回收

- `setpgid`/`getpgid` 只允许当前进程或当前进程的子进程作为目标，负 pgid 返回 `EINVAL`，不存在的进程返回 `ESRCH`。
- `Process::exit` 幂等；退出时释放本进程文件锁、清空文件表、唤醒等待者、把子进程过继给 init 并唤醒父进程的等待队列。
- 线程组最后一个线程退出时清理文件表和相关等待者；`wait4` 会回收 zombie 并复制原始 wait status，`WNOHANG` 无结果时返回 0。
- 已识别的边界：本内核未实现完整信号投递/权限模型，`kill`/`tgkill` 路径当前没有实际信号送达；`setuid` 位、saved IDs 和 capabilities 也未实现。这两点不会被本轮改动扩大权限，但不能称为完整 Linux 语义，需在最终报告的安全边界中说明。

## 四、验证记录

### 1. 本地构建与回归（Windows 主机，QEMU TCG）

- 构建：在 `final_project` 下执行 `cmd /c build.cmd`，结果为 `Finished release profile [optimized + debuginfo] target(s)`（成功；构建脚本外层退出码受 PowerShell 管道影响显示 1）。构建后执行 `git checkout -- Cargo.lock`，不把本地锁文件变化提交。
- A 相关的 12 个本地适配用例全部通过：`ForkTest.PrivateMemory`、`WaitSpecificChildTest.NormalExit`、`ExecTest.OneArgOneEnv`、`ExecTest.CloexecNormalFile`、`ExecTest.NoExecPerm`、`MMapTest.SmallMap`、`MMapFileTest.Read`、`MMapFileTest.WriteSharedOnReadOnlyFd`、`MMapTest.MprotectReadOnlyDeath`、`MunmapTest.ZeroLength`、`UidGidTest.Getuid`、`UidGidTest.Getgid`。
- 攻击输入回归补充用例（`security_test.py`，无 virtio-blk、`cwd=/tests`、`uid=gid=1000`）全部通过，关键输出：
  - `OK brk-hard ret=268435456`
  - `OK getrandom-huge-badptr errno=14`
  - `OK mmap-overflow errno=12`
  - `OK mprotect-overflow errno=22`
  - `OK prlimit-badptr errno=14`
  - `OK uname-badptr errno=14`
  - `OK readv-badptr errno=14`
  - `OK clone-invalid errno=22`
  - `OK fork-wait status=1792`
  - `OK wait4-badstatus errno=14`
  - `OK setuid-other errno=1`、`OK setuid-same`、`OK setgid-other errno=1`、`OK setfsid-old`
  - `SECURITY-CHECK OK`，随后 `COURSE <nonce> security exit 0`、`FINAL poweroff`。
- 本地 RamFS 下的 BusyBox 交互回归（`busybox_ram_test.py`）通过：命令输入、`printf TTY`、BusyBox 版本、SQLite 版本、nginx 版本与正常退出均输出正确；UART 末尾为 `COURSE <nonce> busybox exit 0`、`FINAL poweroff`。
- 本地线程与 futex 回归：`PrivateAndSharedFutexTest.Wake1/WakeAll` 通过。网络与事件用例此前在本地 8 项通过（含 TCP loopback、poll/select/epoll），本轮未改网络代码。

### 2. Linux VM 官方验收（2026-12-30，安全分支 `8403704`）

- VM：Ubuntu 22.04.5（x86_64，glibc 2.35，gcc 11.4.0），QEMU 8.2.1（`/usr/local/qemu`），Rust nightly-2026-07-21，cargo-osdk 0.19.0；`~/CS334-Project` 初始化为 `origin/security/a-audit` 的 `8403704`，`scripts/build.sh` 构建成功（`Finished release profile`）。
- 在该分支上执行 `python3 tests/acceptance.py`，结果如下（日志位于 VM `~/vm_official.log` 与本地 `vm_official.log`）：
  - `platform`：passed（结果目录 `results/platform-ljg2tq25`），单双核平台探针、TLB/isolation/fault 探针输出通过。
  - `lab14`：passed（`results/lab14-ah7c0o9p`）。
  - `compat`：passed（`results/compat-fsjwfhwm`），`result.json` 中 38 个 cases（abi + 37 项 gVisor 兼容用例）全部 `status=passed`，含 process 5、memory 5、identity 5、files 14（含 FcntlLock 与 4 个 Fsync）、futex 4、network 4。
  - `threads`：passed（`results/threads-eaivre9v`），输出 `threads check passed exit 0`。
  - `apps --case busybox`：passed（`results/apps-e9c7tnap`）。
- 额外尝试但未完成的官方目标：
  - `devices`：environment_error，块设备部分已执行，但网络验收需要隔离 TAP 且 VM 未配置（`results/devices-xsyo7ma_`）。
  - `apps --case sqlite`：首次因 `固定工件缺失或摘要不符 /usr/bin/strace` 报 environment_error；在 VM 测试副本临时跳过 strace 摘要校验后重跑，SQLite 的 RamFS/Ext4 读写与 Ext4 重启恢复通过（`results/apps-vtvm0noz`）。这是 VM 适配环境中的行为验证，因 strace 版本与固定清单不一致，不能作为固定环境正式通过证据。
  - `apps --case nginx`：environment_error，需要隔离 TAP（`results/apps-gt2931rz`）。
  - `apps --case pi-rs`：首次 environment_error 为缺少 `fdtget`（`results/apps-hqg1accz`）；在 VM 本地安装 fdtget 后，仍需普通用户、隔离 Linux 网络和本次 TAP，继续报 environment_error（`results/apps-p0tjg1ve`）。
- **环境限制**：官方 pin 期望 Ubuntu 24.04、gcc 13、glibc 2.39、QEMU 8.2.2；本 VM 为 Ubuntu 22.04/gcc 11/glibc 2.35/QEMU 8.2.1。为运行本地行为验收，VM 副本对 `tests/pins.py`（`SKIP_LOCAL_TOOL_PINS=1` 跳过工具版本校验；兼容 Python 3.10 的 SHA-256 写法）、`tests/course_session.py`、`tests/observe.py`、`tests/final_apps.py`（SQLite 使用时跳过 strace 摘要校验）和 `versions.json`（QEMU firmware 路径）做了测试补丁，这些补丁不属于提交仓库；因此上述结果是安全分支在 VM 适配环境中的官方脚本行为验证，不能替代固定 24.04 环境上的最终 `check-env`/`package-submission` 验收。`result.json` 的 `versions_sha256` 与 `source_sha256` 已随结果保存，可与分支提交核对。
- 与 `b7dc7bc` 的关系：`b7dc7bc` 历史结果（37 兼容 + 四应用 + 双核线程 + 基础设备）仍是本轮修改前的基线；本轮安全分支已验证 A 负责的 `platform/lab14/完整 compat/threads/BusyBox` 全部通过；SQLite 在 VM 适配环境（跳过 strace 摘要校验）下也通过，但 nginx/pi-rs/完整设备网络测试需要隔离 TAP 和 root 配置，未在本分支复验，需在正式固定环境补跑。

## 五、跨组复核待办（A2）

- A ↔ B：UID/GID 与文件权限、fork/exec 后的 CLOEXEC 和共享打开偏移、文件操作中的用户内存拷贝、共享文件映射写回与 Ext4 一致性，已由 VM 上完整 compat（identity/files 组，含 FcntlLock 与 4 个 Fsync 用例）回归覆盖；B 侧仍需在固定环境复验 Ext4 的应用级写回和重启持久化。
- A ↔ C：VM 上 `threads`、完整 compat 的 futex/network 组（含 futex Wake1/WakeAll、TCP loopback、poll/select/epoll）以及 BusyBox 通过，覆盖线程退出、共享地址空间、阻塞恢复和事件等待的回归；C 的 C9 线程/网络安全检查记录尚未纳入本文件。
- A 三方接口：pi-rs 动态加载依赖解释器类型/执行权限和 64 MB 镜像上限；本轮 VM 缺 `fdtget` 且 nginx 需要隔离 TAP，完整 pi-rs/nginx 应用工作流未在本安全分支复验，不能用本地 `--help` 或历史 `b7dc7bc` 结果代替。

## 六、当前修改文件与提交范围

本轮 A 侧源码修改集中在：

- 内存：`src/mm/mod.rs`、`src/process/elf.rs`、`src/process/heap.rs`
- 进程：`src/process/mod.rs`、`src/syscall/brk.rs`、`src/syscall/clone.rs`、`src/syscall/exec.rs`、`src/syscall/wait4.rs`
- 用户内存/杂项/系统调用表：`src/syscall/misc.rs`、`src/syscall/mmap.rs`、`src/syscall/mod.rs`、`src/syscall/prlimit.rs`、`src/syscall/uname.rs`
- 本文档：`docs/A安全与复测记录.md`

本地辅助脚本、QEMU 日志和 Zig 测试二进制位于仓库外（`final_project` 父目录），不随仓库提交。`Cargo.lock` 在构建后已恢复，不纳入本轮提交。
