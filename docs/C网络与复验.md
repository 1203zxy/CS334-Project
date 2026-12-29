# C4 和 C5 的 IPv4/TCP 实现与复验

内核使用 [smoltcp 0.12.0](https://crates.io/crates/smoltcp/0.12.0)（[0BSD](https://github.com/smoltcp-rs/smoltcp/blob/v0.12.0/LICENSE-0BSD.txt)）。Cargo.toml 关闭默认功能，启用 alloc、medium-ip、medium-ethernet、proto-ipv4 和 socket-tcp。依赖版本与校验值保存在 Cargo.lock。新机器首次构建需要联网获取依赖或预置 Cargo 缓存。

## 数据路径

- `src/net/mod.rs` 管理本机回环接口和可选的 VirtIO-net 接口。回环地址为 127.0.0.1。课程启动包通过 plic 提供中断控制器参数，通过 network 提供 guest 地址，缺省为 192.0.2.2/30。
- `src/net/device.rs` 将课程网卡的以太网帧交给协议栈。主核空闲任务推进 ARP、TCP 握手、数据传输、重传和关闭。中断回调只确认设备中断和计数。退出时记录实际收发包数。
- `src/net/socket.rs` 将一个打开的 socket 与协议栈句柄关联。每个监听槽可处理一次握手，accept 取走已建立连接并补入新槽。每个接口每个监听端口最多 16 个槽，TCP 句柄总数上限 256，收发缓冲各 16 KiB。最后一个引用释放时关闭写端，保留协议状态以发送剩余数据和 FIN。
- `src/syscall/socket.rs` 处理 RV64 地址、选项、消息和描述符。通过文件表共享非阻塞状态，各描述符独立保存 CLOEXEC。等待期间释放 socket 与协议栈锁。poll、select 和 epoll 共用 C3 的就绪查询。
- 范围限于 IPv4 TCP 和直连子网。未实现 UDP、IPv6、Unix 域套接字、辅助消息及完整 Linux socket 选项。nginx 服务停止与应用验收属于 C6。

## 测试

在课程环境执行 `scripts/selftest.sh compat`。其中 TCP 回环用例会检查临时端口、建立连接、非阻塞读、传输、半关闭和 EOF。ABI 诊断另计。

补充测试使用当前 release 内核。在课程私有网络命名空间内，确保仅有 lo 和一个专用 TAP。TAP 地址设为 192.0.2.1/30，MAC 为 02:00:00:00:05:01，无默认路由。以拥有该 TAP 的普通用户运行以下命令。

```sh
python3 tests/tcp_probe.py finaltap
```

RV64 客户机先检查本机拒绝连接，随后主动连接外端，验证非阻塞 connect、SO_ERROR、消息收发与 MSG_PEEK。宿主同时连接四路，每路发送 65536 字节随机数据并半关闭，客户机通过 epoll 和 accept4 接收四条连接，宿主逐字节核对回传内容和 EOF。guest.log 应记录 tcp ok、非零收发计数和正常退出。此测试不启动 nginx。
