# C4 至 C7 的 IPv4/TCP 实现与复验

内核使用 [smoltcp 0.12.0](https://crates.io/crates/smoltcp/0.12.0)（[0BSD](https://github.com/smoltcp-rs/smoltcp/blob/v0.12.0/LICENSE-0BSD.txt)）。Cargo.toml 关闭默认功能，启用 alloc、medium-ip、medium-ethernet、proto-ipv4 和 socket-tcp。依赖版本与校验值保存在 Cargo.lock。新机器首次构建需要联网获取依赖或预置 Cargo 缓存。

## 数据路径

- `src/net/mod.rs` 管理本机回环接口和可选的 VirtIO-net 接口。回环地址为 127.0.0.1。课程启动包通过 plic 提供中断控制器参数，通过 network 提供 guest 地址，缺省为 192.0.2.2/30。
- `src/net/device.rs` 将课程网卡的以太网帧交给协议栈。主核空闲任务推进 ARP、TCP 握手、数据传输、重传和关闭。中断回调只确认设备中断和计数。退出时记录实际收发包数。
- `src/net/socket.rs` 将一个打开的 socket 与协议栈句柄关联。每个监听槽可处理一次握手，accept 取走已建立连接并补入新槽。每个接口每个监听端口最多 16 个槽，TCP 句柄总数上限 256，收发缓冲各 16 KiB。最后一个引用释放时关闭写端，保留协议状态以发送剩余数据和 FIN。
- `src/syscall/socket.rs` 处理 RV64 地址、选项、消息和描述符。通过文件表共享非阻塞状态，各描述符独立保存 CLOEXEC。等待期间释放 socket 与协议栈锁。poll、select 和 epoll 共用 C3 的就绪查询。
- 范围限于 IPv4 TCP 和直连子网。未实现 UDP、IPv6、具名 Unix 域套接字、辅助消息及完整 Linux socket 选项。

## 测试

在课程环境执行 `scripts/selftest.sh compat`。其中 TCP 回环用例会检查临时端口、建立连接、非阻塞读、传输、半关闭和 EOF。ABI 诊断另计。

补充测试使用当前 release 内核。在课程私有网络命名空间内，确保仅有 lo 和一个专用 TAP。TAP 地址设为 192.0.2.1/30，MAC 为 02:00:00:00:05:01，无默认路由。以拥有该 TAP 的普通用户运行以下命令。

```sh
python3 tests/tcp_probe.py finaltap
```

RV64 客户机先检查本机拒绝连接，随后主动连接外端，验证非阻塞 connect、SO_ERROR、消息收发与 MSG_PEEK。宿主同时连接四路，每路发送 65536 字节随机数据并半关闭，客户机通过 epoll 和 accept4 接收四条连接，宿主逐字节核对回传内容和 EOF。guest.log 应记录 tcp ok、非零收发计数和正常退出。此测试不启动 nginx。

## C6 nginx

在课程环境的仓库根目录执行以下命令。

```sh
sudo bash tools/network-apps.sh "$(id -un)" "$PWD" "$PWD/resources" nginx
```

外部客户端在 ApacheBench 前后各用 8 个并发连接，每条连接连续请求两次并核对正文。quick 验收还要求 ApacheBench 完成 240 次请求，检查失败数、非 2xx 响应、正文长度和连接复用。正式性能测量另行执行。

- RV64 `sendfile` 从可读 inode 分批读入至多 16 KiB，再交给目标描述符。按实际写入量更新指定偏移或源文件位置，支持非阻塞短写。
- 课程网络进程注册 SIGTERM 处理函数后，在事件等待期间检查 OpenSBI 串口。宿主发送 EOT 时，等待返回 EINTR，内核保存被中断线程的寄存器和浮点状态，切换到用户处理函数。处理函数通过只读可执行页上的 `rt_sigreturn` 恢复上下文。退出码来自进程自身，网络收发计数在回收后输出。
- 该路径仅支持课程服务单次停止。提供 siginfo，未实现用户可编辑的 ucontext、备用信号栈、完整信号屏蔽与嵌套投递。

## C7 pi-rs

在课程环境的仓库根目录执行以下命令。第二条命令使用第一条命令生成的 release 内核。

```sh
sudo bash tools/network-apps.sh "$(id -un)" "$PWD" "$PWD/resources" pi-rs
python3 tests/ipc_probe.py
```

- 批处理启动时，显式输入文件优先。未挂载 VirtIO 终端且没有输入文件时，标准输入连接到 RamFS 的 `/dev/null`。交互式 BusyBox 保留原有终端。
- Tokio 通过本机 `AF_UNIX` 流式套接字对接收通知，工具进程用 `SOCK_SEQPACKET` 套接字对传递启动状态。每端接收队列限制为 64 KiB，支持非阻塞、对端关闭和 epoll 就绪通知。管道读写端可分别设置非阻塞模式，复制的描述符共享同一端的状态。
- 子进程继承进程组，在单会话内支持 `setpgid` 和 `getpgid`。已注册的 SIGCHLD 处理函数可在返回用户态时收到退出通知，多个待处理通知可合并，`wait4` 分别回收子进程。信号处理沿用 C6 的上下文恢复路径。
- OSTD 调度后回调在用户任务恢复执行时激活所属地址空间。Ext4 等待块设备后，内核可继续向原调用者的用户缓冲区复制数据。
- 查看结果目录的 `pi-rs/assistant-result.json`。核对 7 次 HTTP/SSE 模型请求、6 次工具调用、3 条版本命令的输出通道和退出码、宿主磁盘同步，以及重启前后的磁盘哈希和导出会话。补充探针独立检查套接字消息边界、管道、进程组、SIGCHLD 和 epoll。
