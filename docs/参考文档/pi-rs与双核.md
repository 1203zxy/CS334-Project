# pi-rs 与用户态双核

本页说明两个任务：让 pi-rs 完成编程助手工作流，以及让两个 CPU 运行用户线程。

## pi-rs 工作流

pi-rs 是一个 Rust 编写的 AI 编程助手。实验使用固定版本 0.1.1，以非交互命令行方式运行。随包模型服务通过 TAP 返回 HTTP/SSE 响应，依次给出以下工具调用：

1. `read`：读取测试生成的输入文件。
2. `write`：写出指定内容。
3. `bash`：启动 shell，读取输入并通过重定向创建另一个文件。
4. 三次 `bash` 分别查询 BusyBox、SQLite 和 nginx 的版本。工具输出含标准输出、标准错误和退出状态。
5. 模型核对回传结果并结束会话。

验收脚本随后用同一 ext4 磁盘镜像再次启动内核，由 pi-rs 读取并导出保存的会话。

### 需要实现的支持

| 部分 | 任务 |
| --- | --- |
| 动态装载 | 映射主程序与 `PT_INTERP` 指定的 GNU 解释器，设置 `AT_ENTRY`、`AT_BASE`，从解释器入口开始执行，由解释器完成重定位。 |
| 内存和运行库 | 提供 TLS、匿名与文件映射、`mprotect`、`munmap`；通过 VFS 的 `/lib/` 提供随包库，各文件使用独立 inode。 |
| 网络等待 | 支持出站 TCP、非阻塞连接、`SO_ERROR`、`ppoll` 和 epoll，处理数据到达、连接结束及连接错误。 |
| 工具子进程 | 支持管道、`AF_UNIX SOCK_SEQPACKET`、进程组、fork 风格克隆、exec、`SIGCHLD` 和 wait。随包 BusyBox 提供 shell 和 `cat`，通过 `argv[0]` 选择命令。 |
| 文件与会话 | 将输入、工具生成的文件和会话写入 ext4，完成同步，并在下次启动读回。 |

### 自测

```sh
riscv64-linux-gnu-readelf -l -d resources/agent/pi-rs
sudo bash tools/network-apps.sh "$(id -un)" "$PWD" "$PWD/resources" pi-rs
```

通过条件为七次模型请求完成，六次工具调用成功。两个输出文件内容正确，三个版本与输出通道符合约定，磁盘完成同步，重启后导出内容与保存的会话一致。

在命令打印的结果目录中查看 `pi-rs/assistant-result.json`，以及子目录中的 `guest.log`、`http.log` 和 `host-sync.log`。起点的 `load_error Unsupported` 从动态 ELF 装载开始排查；工具启动问题查看管道、`setpgid`、exec 和 wait；模型请求问题查看连接状态与网卡收发。

## 用户态双核

公开程序 [thread-probe.c](../../tests/thread-probe.c) 创建两个 pthread：

1. 主线程等待两个工作线程就绪，再通过条件变量同时释放它们。
2. 两个工作线程分别保存 TLS 值，并计算测试给定的数据。
3. 主线程汇总结果，完成两次 join。

内核需要支持线程创建与退出、独立 TLS、futex 等待与唤醒，以及双核调度。

```sh
scripts/selftest.sh threads
```

通过条件：TLS、计算结果、条件变量和 join 检查成功；两个 CPU 均执行用户线程，次核记录中的线程 ID 与本次工作线程一致。结果位于 `result.json` 和 `threads/threads-check/guest.log`。
