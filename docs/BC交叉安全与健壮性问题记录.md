# B、C 交叉安全与健壮性问题记录

**BC-1 至 BC-4 已在 `210a88e` 修复，集成回归通过。** C 在 `8b025a3` 上发现问题，`fbf50b3` 保存了原始记录。合入 A 的安全分支后，三人集成版完成以下复验。完整验收范围见[三人交接](三人交接.md)。

## 修复与复验

| 编号 | 实现 | 复验结果与边界 |
|---|---|---|
| BC-1 | 管道和套接字按一次请求分散读取、聚合写入，部分成功时返回已传输字节数。流式写入最多聚合 64 KiB，允许短写。 | 管道和流套接字短读返回已读长度。Unix 顺序包一次写入一条，跨段读取只消费一条，截断后下一条仍可读。 |
| BC-2 | 管道读写和阻塞记录锁使用 [wait_io](../src/fs/events.rs)。线程组退出时唤醒等待者并复查退出标志。 | 父进程保留管道写端或文件锁时，多线程子进程均正常退出。测试未保证每轮都已进入睡眠，也未单独测满管道写者的退出时序。 |
| BC-3 | [commit_sendfile](../src/fs/util/mod.rs) 在目标写入后比较源位置，仅在仍等于起点时推进。显式偏移独立更新。 | Linux 与三轮来宾对照均传出 `abcd`，位置为 4，随后可读 `efgh`。并发读取仍可看到相同前缀，已消除本例二次推进造成的跳读。 |
| BC-4 | 管道、Unix/TCP 套接字和匿名对象提供合成元数据，补齐相关对象的非阻塞控制和可读字节查询。 | 管道两端 inode 一致，Unix 套接字类型、eventfd、epoll、非阻塞切换与可读字节数检查通过。设备号与 inode 号使用项目内标识。 |

[IPC 测试](../tests/ipc-probe.c)经[测试脚本](../tests/ipc_probe.py)在来宾连续通过三轮，原生 Linux 对照通过。[文件系统回归](../src/fs/regression.rs)另含偏移提交检查。BC-3 并发对照使用本机临时探针，独立于仓库回归。

## 修复前的观察

下文保留 C 的原始现象、当时的接口讨论和本地证据路径。`results/` 由 Git 忽略，原始探针和日志仅在持有对应材料的机器上可用。

| 编号 | 严重程度 | 交叉位置 | 修复前影响 |
|---|---|---|---|
| BC-1 | 高 | 通用 `readv`/`writev` 与 C 管道、流套接字、`SOCK_SEQPACKET` | 已消费数据后返回错误、消息边界分裂、报文尾数据丢失，阻塞路径可能多等一次或挂起 |
| BC-2 | 高 | C 线程组退出与 B 管道/文件锁等待队列 | 阻塞线程不会被进程组退出唤醒，进程无法完成退出并长时间占用资源 |
| BC-3 | 中 | B 共享文件偏移与 C `sendfile` 阻塞套接字写入 | 并发读同一打开文件时重复发送数据，随后跳过未读字节 |
| BC-4 | 中 | B 描述符元数据和通用 ioctl 与 C 创建的描述符 | `fstat`、Unix 套接字 `FIONBIO` 与 Linux 不一致，依赖描述符类型的库可能误判或失败 |

### BC-1：向量 I/O 没有保持 C 管道和套接字语义

参与代码：

- B/VFS 公共读取循环：[syscall/mod.rs](../src/syscall/mod.rs) 的 `sys_readv`，每个 `iovec` 调用一次 `sys_read`。
- B/VFS 公共写入循环：[syscall/write.rs](../src/syscall/write.rs) 的 `sys_writev`，每个 `iovec` 调用一次 `FileLike::write`。
- C 文件对象：[local.rs](../src/fs/local.rs)、[pipe.rs](../src/fs/pipe.rs)、[socket.rs](../src/net/socket.rs)。

`readv` 在第二个 `iovec` 返回 `EAGAIN` 时直接传播错误，没有保留前面已经读取的 `total`。这既会让已消费的字节随错误返回而丢失，也可能在第一段刚好填满后继续发起第二次阻塞读。`writev` 把每个 `iovec` 分别写入 `FileLike`，对 `SOCK_SEQPACKET` 会拆成多个报文。`readv` 对 `SOCK_SEQPACKET` 则逐段调用接收，第一次接收会消费整个报文，剩余报文数据直接丢失。

Linux 与项目内核的同一静态 RV64 探针对照：

```text
Linux:
pipe readv n=1 errno=0 a=41 b=00
stream readv n=1 errno=0 a=42 b=00
packet writev n=4 first=4:ABCD second=-1
packet readv n=4 errno=0 a=5758 b=595a remain=-1

项目内核:
pipe readv n=-1 errno=11 a=41 b=00
stream readv n=-1 errno=11 a=42 b=00
packet writev n=4 first=2:AB second=2:CD
packet readv n=-1 errno=11 a=5758 b=0000 remain=-1
```

其中管道和非阻塞流套接字已经写入首字节到用户缓冲区，调用却返回 `EAGAIN`。`SOCK_SEQPACKET` 写入两个 iovec 被拆为两个报文，读取一个四字节报文时只得到前两字节 `WX`，后两字节 `YZ` 丢失并返回 `EAGAIN`。

当时的对接建议

1. 决定向量 I/O 在 `FileLike` 层提供 gather/scatter 接口，还是由公共系统调用层按文件类型聚合。
2. 明确部分成功后遇到 `EAGAIN`/`EFAULT` 的返回值，必须保留已成功字节数。
3. 为 `SOCK_SEQPACKET` 明确一个 `writev` 对应一个报文、一个 `readv` 消费一个报文并截断剩余部分的规则。

证据与临时探针：

- `results/bc-cross/vectored-guest.log`
- `results/bc-probe-tools/bc-vectored.c`

### BC-2：线程组退出不能取消 B 的原生等待队列

参与代码：

- C 线程组退出：[thread.rs](../src/process/thread.rs) 的 `Process::exit_group` 只调用 `futex::cancel`。
- B 管道等待：[pipe.rs](../src/fs/pipe.rs) 的 `PipeReader::read` 和 `PipeWriter::write` 使用各自的 `readable`/`writable` `WaitQueue`。
- B 记录锁等待：[locks.rs](../src/fs/locks.rs) 的 `Locks::apply` 使用独立 `changed` `WaitQueue`。

管道探针让一个线程阻塞在空管道读，另一个线程调用 `SYS_exit_group(0)`。Linux 立即结束全部线程并以 0 退出；项目内核运行超过 4 秒仍未结束，测试器报告“运行超时”。`exit_group` 设置退出标记并取消 futex 后，阻塞线程仍停在 `readable.wait_until` 中。由于最后一个线程没有执行 `finish_thread`，进程的文件表也不会清理，进程无法进入僵尸回收和关机路径。

`Locks::apply` 的 `changed.wait_until(try_lock)` 具有同样的生命周期模式。该路径由源码审查确认存在同一缺口，本轮没有构造双进程持锁后线程退出的稳定动态样本。

当时的对接建议

1. 定义进程组退出时的统一取消/唤醒协议，覆盖 futex、管道、记录锁和其他内部等待队列。
2. B 的等待条件必须检查所属进程的退出状态，或者 C 在 `exit_group` 中能枚举并唤醒这些等待者。
3. 验证取消后所有线程尽快完成 `finish_thread`，文件表、锁和等待项均被释放。

证据与临时探针：

- `results/bc-cross/exit-pipe-guest.log`
- `results/bc-probe-tools/bc-exit-pipe.c`

### BC-3：`sendfile` 在阻塞写期间丢失共享文件偏移所有权

参与代码：

- B 文件位置：[util/mod.rs](../src/fs/util/mod.rs) 的 `FileInode::position` 和 `FileInode::read`/`write`。
- C `sendfile` 与套接字写入：[files.rs](../src/syscall/files.rs) 的 `sendfile`，以及 [local.rs](../src/fs/local.rs) 的阻塞发送。

`sendfile` 先通过 `src.seek(0, 1)` 读取当前位置，再直接调用 `node.read_at(pos, ...)`，随后在目标套接字上阻塞写入，最后执行 `src.seek(sent, 1)`。读阶段和写回阶段不是同一个文件位置事务，且阻塞期间没有持有 `FileInode::position` 锁。

探针填满 Unix 流套接字队列后，让线程 A 在 `sendfile` 的发送阶段阻塞。线程 B 同时从同一源文件描述符读取四个字节，随后释放套接字队列：

```text
Linux:
main=4:ABCD send=4 errno=0 pos=4

项目内核:
main=4:ABCD send=4 errno=0 pos=8
```

两边都观察到普通 `read` 与 `sendfile` 读到了同一段 `ABCD`。项目内核随后按“当前偏移 + 已发送字节”把偏移推进到 8，导致文件中的 `EFGH` 从未被任何一路读取就跳过。Linux 在该并发顺序下保持位置为 4。该问题属于静默数据重复与跳过。

当时的对接建议

1. 由 B 提供原子的文件位置预留/提交或比较更新接口，避免 C 在阻塞后按相对当前值 `seek`。
2. 确定 `sendfile` 阻塞期间其他线程执行 `read`、`write`、`lseek`、`sendfile` 的线性化语义。
3. 决定是串行化共享偏移操作，还是采用“预留位置、短写后回退未使用范围”的方式。

证据与临时探针：

- `results/bc-cross/sendfile-race-guest.log`
- `results/bc-probe-tools/bc-sendfile-race.c`

### BC-4：描述符元数据与 ioctl 没有覆盖 C 的文件对象

参与代码：

- B `fstat`：[files.rs](../src/syscall/files.rs) 通过 `inode(p, fd)` 取 `Inode`，没有为 C 文件对象提供元数据分支。
- 公共 ioctl：[syscall/mod.rs](../src/syscall/mod.rs) 只调用 `file.as_socket()`；`LocalSocket`、管道、eventfd 和 epoll 没有对应处理。
- C 文件对象：`Socket`、`LocalSocket`、`EventFd`、`Epoll` 不实现 `as_inode()`。

Linux 与项目内核的同一静态 RV64 探针对照：

```text
Linux:
unix fstat=0 errno=0 mode=140000
pipe fstat=0 errno=0 mode=10000
event fstat=0 errno=0 mode=0
epoll fstat=0 errno=0 mode=0
unix FIONBIO=0 errno=0 GETFL=802

项目内核:
unix fstat=-1 errno=22 mode=0
pipe fstat=-1 errno=22 mode=0
event fstat=-1 errno=22 mode=0
epoll fstat=-1 errno=22 mode=0
unix FIONBIO=-1 errno=25 GETFL=2
```

项目内核对所有 C 描述符的 `fstat` 返回 `EINVAL`，对 `LocalSocket` 的 `FIONBIO` 返回 `ENOTTY` 且非阻塞状态未改变。Linux 能正确返回套接字、管道和匿名描述符类型，并允许 Unix 套接字设置 `FIONBIO`。这类失败不会直接造成内核内存破坏，但会使依赖 `fstat` 判断描述符类型的程序、复制/日志逻辑或事件循环初始化失败。

当时的对接建议

1. 为 `FileLike` 增加可由 B 文件表统一读取的类型元数据，至少区分常规文件、目录、管道、Unix 套接字、TCP 套接字、eventfd 和 epoll。
2. 把 `FIONBIO`、`FIONREAD` 等操作下沉到文件对象能力接口，避免公共 syscall 只识别 TCP `Socket`。
3. 明确匿名描述符的 `st_mode`、`st_ino`、`st_dev` 和 `st_nlink` 兼容值。

证据与临时探针：

- `results/bc-cross/fd-guest.log`
- `results/bc-probe-tools/bc-fd.c`
