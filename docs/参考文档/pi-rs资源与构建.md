# pi-rs 资源与来源

`resources/agent/` 提供 pi-rs 0.1.1、动态解释器、运行库和 shell。下表路径相对于该目录。自测使用这些固定 RV64 文件，工作流程见 [pi-rs 与双核](pi-rs与双核.md)。

| 工件 | 来源、版本和许可 |
| --- | --- |
| `pi-rs` | [hakergeniusz/pi-rs](https://github.com/hakergeniusz/pi-rs)，提交 `7affb2f9edcea842cee8e846992b8a9dc93e18c9`、工作区版本 0.1.1、MIT，Cargo.lock 随附。 |
| `gnu/ld-linux-riscv64-lp64d.so.1`、`libc.so.6`、`libm.so.6` | Ubuntu 24.04 的 `libc6-riscv64-cross=2.39-0ubuntu8cross1`，源包 [cross-toolchain-base 68ubuntu5](https://launchpad.net/ubuntu/+source/cross-toolchain-base/68ubuntu5)，glibc 2.39，各文件许可见 `licenses/`。 |
| `gnu/libgcc_s.so.1` | Ubuntu 的 `libgcc-s1-riscv64-cross=14.2.0-4ubuntu2~24.04.1cross1`，源包 [gcc-14-cross 4ubuntu3.3](https://launchpad.net/ubuntu/+source/gcc-14-cross/4ubuntu3.3)，GCC 运行时许可见 `licenses/`。 |
| `sh` | [BusyBox 1.36.1](https://busybox.net/downloads/busybox-1.36.1.tar.bz2)，GPL-2.0-only，配置和构建方法见 [固定工件](BusyBox与speedtest1构建.md)。 |
| `gnu/ld-musl-riscv64.so.1` | 同一根文件系统中的 musl 1.2.5-r24，MIT。[Alpine 配方和补丁](https://github.com/alpinelinux/aports/tree/fd05fc094264bce4fb76efc6c7f61ba4abfcb609/main/musl) · [上游源码](https://musl.libc.org/releases/musl-1.2.5.tar.gz) |

[Alpine 固定根文件系统](https://dl-cdn.alpinelinux.org/alpine/v3.23/releases/riscv64/alpine-minirootfs-3.23.8-riscv64.tar.gz) 的 SHA-256 是 `8d811b1aff11a6e40433c219142e06496a4f92dd06d86eefca58f62602ce3f24`。musl 解释器取自其中的 `./lib/ld-musl-riscv64.so.1`。GNU 库取自上述交叉包的 `/usr/riscv64-linux-gnu/lib`。

## 校验资源

从工程顶层执行：

```sh
(cd resources/agent && sha256sum -c SHA256SUMS)
```

自测也会按 `tests/agent-assets.json` 自动核对程序和运行库。

## 从源码重建

需要研究 pi-rs 构建时，在 [基础环境](../主要文档/环境与测试.md) 上安装 GNU RISC-V C++ 工具链，再从工程顶层执行：

```sh
sudo apt-get install --no-install-recommends g++-riscv64-linux-gnu
bash resources/build/rebuild-pi-rs.sh "$PWD/pi-rs-rebuilt"
```

脚本会创建输出目录，联网获取固定提交和锁定依赖，然后离线构建。结果保存在 `pi-rs-rebuilt/pi-rs`，ELF 段信息保存在同目录的 `pi-rs-readelf.log`。

构建采用 GNU RV64 PIE、Rust `nightly-2026-04-03` 和 `--no-default-features`，优化级别为 1，关闭 LTO，并链接 `libatomic`。运行时使用 GNU 解释器、glibc、libm、libgcc_s 和 TLS。该配置启用模型、文件工具、shell 和会话功能，依赖中保留嵌入式 QuickJS。完整选项见 [重建脚本](../../resources/build/rebuild-pi-rs.sh)。
