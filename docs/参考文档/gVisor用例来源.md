# gVisor 兼容用例

清单固定到 gVisor 提交 `e0fd29a38fec6a6667513708250f5dc1315deef6`，上游源码归档于 `tests/compat/gvisor/upstream/`，使用 Apache-2.0 许可。[上游文件](https://github.com/google/gvisor/tree/e0fd29a38fec6a6667513708250f5dc1315deef6/test/syscalls/linux) · [许可](../../tests/compat/gvisor/LICENSE) · [正式清单](../../tests/compat/formal.json)

公开运行器使用 `tests/compat/gvisor/` 中的静态 RV64 C 适配器 `selected.c` 和 `fsync.c`。替换 GoogleTest、Bazel、辅助进程和测试工具包装，保留受测的系统调用行为。文件场景用每轮新建的 Ext4 工作目录，运行身份 UID/GID 1000。使用同一源文件与编译参数在 RV64 Linux 和 OSTD 运行。

| 组 | 公开参数及适配 |
| --- | --- |
| files | 在普通工作目录创建临时文件。检查读写、EOF、FD 权限、偏移继承、rename/unlink、目录、truncate、进程间记录锁和四类同步操作。 |
| process | 使用适配器自身的 ELF 作为 exec 叶子，验证参数、环境、子进程退出和 FD 继承。执行位测试使用临时普通文件。 |
| memory | 以 RV64 页大小检查匿名或文件映射、只读描述符共享映射、撤权和无效长度。 |
| identity | 采用普通用户参数。用 `getresuid/getresgid` 复核身份，以实际路径验证访问、目录搜索和已打开 FD 的权限语义。 |
| futex | 固定为私有参数，等待者通过线程到达记录和握手协调。覆盖不匹配、超时、单唤醒与五等待者。 |
| network | 固定 IPv4 loopback 参数。TCP 适配器也检查收发、非阻塞读取与半关闭。poll 使用管道，epoll 使用 eventfd，select 检查零超时。 |

例如运行 `scripts/selftest.sh compat --group files` 或 `scripts/selftest.sh compat --case FsyncTest.TempFileSucceeds`。

Wake1 与 WakeAll 先由等待者确认已启动，再统一释放进入等待的尝试。每轮使用独立等待队列生命周期，最多四轮，逐步放宽调度窗口。部分唤醒后本轮等待者有界退出，下一轮重新建线程。每轮核对报告数与实际返回 0 的人数，WakeAll 仅接受同一轮一次调用足额完成。可设置 `COURSE_FUTEX_DELAY=1` 注入 200 ms 启动延迟，再加 `COURSE_FUTEX_LOAD=1` 启动受控计算负载。公开清单记录适配器源码摘要。
