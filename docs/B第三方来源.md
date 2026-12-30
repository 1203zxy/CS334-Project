# 第三方来源、固定版本与用途

## 课程代码与工具

项目从课程 Lab14（`6c93b54fb2e2879e965daa7492e92c16934ed9d5`）扩展，保留 [MPL 文本](../LICENSE-MPL)。内核使用 [Asterinas v0.19.0](https://github.com/asterinas/asterinas/tree/c4b7ed575b7b32773475b194d2ad41fb6d03765b) 的 OSTD 和 OSDK 分配器。[prepare.sh](../scripts/prepare.sh) 校验源码包并应用课程的 [RISC-V IPI 补丁](../scripts/patches/ostd-riscv-ack-ipi-before-drain.patch)。Ext4 的卷、日志和文件操作来自 rsext4，本组实现 VFS、挂载适配、设备读写和缓存。网络使用 smoltcp。

| 工件 | 版本、来源与使用位置 |
|---|---|
| Linux 兼容测试 | [gVisor e0fd29a](参考文档/gVisor用例来源.md)，Apache-2.0，课程提供 RV64 C 适配和上游存档 |
| Shell | [BusyBox 1.36.1](参考文档/BusyBox与speedtest1构建.md)，GPL-2.0-only，提供独立应用及 pi-rs 命令 |
| 存储 | [SQLite 3.54.1](https://sqlite.org/2026/sqlite-autoconf-3540100.tar.gz) 和同版 [speedtest1.c](https://github.com/sqlite/sqlite/blob/version-3.54.1/test/speedtest1.c)，SQLite 公有领域发布，使用课程固定程序 |
| HTTP | [nginx 1.30.8](https://nginx.org/download/nginx-1.30.8.tar.gz)，BSD-2-Clause，课程静态程序。重建材料另列 cJSON 1.7.19，见 [来源及摘要](../resources/build/sources.tsv) |
| 助手应用 | [pi-rs 0.1.1](参考文档/pi-rs资源与构建.md)，MIT，提交 `7affb2f9edcea842cee8e846992b8a9dc93e18c9`。同页列出 glibc 2.39、musl 1.2.5-r24、libgcc_s 及随包许可 |
| 构建 | Rust nightly-2026-07-21、cargo-osdk 0.19.0、Ubuntu GNU RV64 GCC 13.3.0、交叉 glibc 2.39 |
| 运行与测量 | Ubuntu 24.04 的 QEMU 8.2.2、OpenSBI 1.3、strace 6.8、e2fsprogs、ApacheBench 2.3（apache2-utils 2.4.58-1ubuntu8.20）。[固定配置](../versions.json) 与 [安装说明](主要文档/环境与测试.md) 列明软件包、下载地址和散列 |

## Rust 依赖

根据 [Cargo.lock](../Cargo.lock) 和下面的命令生成，按 RV64 目标解析，包括构建及宏依赖。表中许可沿用各包 Cargo 元数据声明。工具链自带的 core、alloc 和 compiler_builtins 随固定 Rust 工具链构建。应用独立依赖见上表，未计入内核依赖。

```bash
cargo metadata --locked --offline --format-version 1 --filter-platform riscv64imac-unknown-none-elf
```

| 关系 | 来源 | 版本 | 声明许可 |
|---|---|---|---|
| 直接 | [align_ext](https://crates.io/crates/align_ext/0.1.0) | 0.1.0 | MPL-2.0 |
| 直接 | [bitflags](https://crates.io/crates/bitflags/1.3.2) | 1.3.2 | MIT/Apache-2.0 |
| 直接 | [id-alloc](https://crates.io/crates/id-alloc/0.1.0) | 0.1.0 | MPL-2.0 |
| 直接 | [include_bytes_aligned](https://crates.io/crates/include_bytes_aligned/0.1.4) | 0.1.4 | MIT |
| 直接 | [int-to-c-enum](https://crates.io/crates/int-to-c-enum/0.1.0) | 0.1.0 | MPL-2.0 |
| 直接 | [log](https://crates.io/crates/log/0.4.28) | 0.4.28 | MIT OR Apache-2.0 |
| 直接 | [osdk-frame-allocator](https://github.com/asterinas/asterinas/tree/v0.19.0) | 0.19.0 | MPL-2.0 |
| 直接 | [osdk-heap-allocator](https://github.com/asterinas/asterinas/tree/v0.19.0) | 0.19.0 | MPL-2.0 |
| 直接 | [ostd](https://github.com/asterinas/asterinas/tree/v0.19.0) | 0.19.0 | MPL-2.0 |
| 直接 | [owo-colors](https://crates.io/crates/owo-colors/3.5.0) | 3.5.0 | MIT |
| 直接 | [riscv](https://crates.io/crates/riscv/0.11.1) | 0.11.1 | ISC |
| 直接 | [rsext4](https://crates.io/crates/rsext4/0.9.2) | 0.9.2 | Apache-2.0 |
| 直接 | [sbi-rt](https://crates.io/crates/sbi-rt/0.0.3) | 0.0.3 | MulanPSL-2.0 OR MIT |
| 直接 | [smoltcp](https://crates.io/crates/smoltcp/0.12.0) | 0.12.0 | 0BSD |
| 直接 | [spin](https://crates.io/crates/spin/0.9.8) | 0.9.8 | MIT |
| 直接 | [xmas-elf](https://crates.io/crates/xmas-elf/0.8.0) | 0.8.0 | Apache-2.0 OR MIT |
| 直接 | [zerocopy](https://crates.io/crates/zerocopy/0.8.66) | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT |
| 间接 | [align_ext](https://github.com/asterinas/asterinas/tree/v0.19.0) | 0.1.0 | MPL-2.0 |
| 间接 | [autocfg](https://crates.io/crates/autocfg/1.5.0) | 1.5.0 | Apache-2.0 OR MIT |
| 间接 | [bit_field](https://crates.io/crates/bit_field/0.10.3) | 0.10.3 | Apache-2.0/MIT |
| 间接 | [bitflags](https://crates.io/crates/bitflags/2.13.2) | 2.13.2 | MIT OR Apache-2.0 |
| 间接 | [bitvec](https://crates.io/crates/bitvec/1.0.1) | 1.0.1 | MIT |
| 间接 | [byteorder](https://crates.io/crates/byteorder/1.5.1) | 1.5.1 | Unlicense OR MIT |
| 间接 | [cfg-if](https://crates.io/crates/cfg-if/1.0.3) | 1.0.3 | MIT OR Apache-2.0 |
| 间接 | [critical-section](https://crates.io/crates/critical-section/1.2.0) | 1.2.0 | MIT OR Apache-2.0 |
| 间接 | [darling](https://crates.io/crates/darling/0.13.4) | 0.13.4 | MIT |
| 间接 | [darling_core](https://crates.io/crates/darling_core/0.13.4) | 0.13.4 | MIT |
| 间接 | [darling_macro](https://crates.io/crates/darling_macro/0.13.4) | 0.13.4 | MIT |
| 间接 | [defmt](https://crates.io/crates/defmt/0.3.101) | 0.3.101 | MIT OR Apache-2.0 |
| 间接 | [defmt](https://crates.io/crates/defmt/1.2.0) | 1.2.0 | MIT OR Apache-2.0 |
| 间接 | [defmt-macros](https://crates.io/crates/defmt-macros/1.2.0) | 1.2.0 | MIT OR Apache-2.0 |
| 间接 | [defmt-parser](https://crates.io/crates/defmt-parser/1.1.0) | 1.1.0 | MIT OR Apache-2.0 |
| 间接 | [embedded-hal](https://crates.io/crates/embedded-hal/1.0.0) | 1.0.0 | MIT OR Apache-2.0 |
| 间接 | [fdt](https://crates.io/crates/fdt/0.1.5) | 0.1.5 | MPL-2.0 |
| 间接 | [fnv](https://crates.io/crates/fnv/1.0.7) | 1.0.7 | Apache-2.0 / MIT |
| 间接 | [funty](https://crates.io/crates/funty/2.0.0) | 2.0.0 | MIT |
| 间接 | [getrandom](https://crates.io/crates/getrandom/0.3.4) | 0.3.4 | MIT OR Apache-2.0 |
| 间接 | [gimli](https://crates.io/crates/gimli/0.28.1) | 0.28.1 | MIT OR Apache-2.0 |
| 间接 | [gimli](https://crates.io/crates/gimli/0.34.0) | 0.34.0 | MIT OR Apache-2.0 |
| 间接 | [hash32](https://crates.io/crates/hash32/0.3.1) | 0.3.1 | MIT OR Apache-2.0 |
| 间接 | [heapless](https://crates.io/crates/heapless/0.8.0) | 0.8.0 | MIT OR Apache-2.0 |
| 间接 | [id-alloc](https://github.com/asterinas/asterinas/tree/v0.19.0) | 0.1.0 | MPL-2.0 |
| 间接 | [ident_case](https://crates.io/crates/ident_case/1.0.1) | 1.0.1 | MIT/Apache-2.0 |
| 间接 | [inherit-methods-macro](https://github.com/asterinas/inherit-methods-macro/tree/98f7e3eb9efdac98faf5a7076f154f30894b9b02) | 0.1.0 | 该版本 Cargo 元数据未声明 |
| 间接 | [int-to-c-enum-derive](https://crates.io/crates/int-to-c-enum-derive/0.1.1) | 0.1.1 | MPL-2.0 |
| 间接 | [lock_api](https://crates.io/crates/lock_api/0.4.13) | 0.4.13 | MIT OR Apache-2.0 |
| 间接 | [managed](https://crates.io/crates/managed/0.8.0) | 0.8.0 | 0BSD |
| 间接 | [num-traits](https://crates.io/crates/num-traits/0.2.19) | 0.2.19 | MIT OR Apache-2.0 |
| 间接 | [ostd-macros](https://github.com/asterinas/asterinas/tree/v0.19.0) | 0.19.0 | MPL-2.0 |
| 间接 | [ostd-pod](https://github.com/asterinas/asterinas/tree/v0.19.0) | 0.4.0 | MPL-2.0 |
| 间接 | [ostd-pod-macros](https://github.com/asterinas/asterinas/tree/v0.19.0) | 0.4.0 | MPL-2.0 |
| 间接 | [ostd-test](https://github.com/asterinas/asterinas/tree/v0.19.0) | 0.19.0 | MPL-2.0 |
| 间接 | [padding-struct](https://github.com/asterinas/asterinas/tree/v0.19.0) | 0.2.0 | MPL-2.0 |
| 间接 | [paste](https://crates.io/crates/paste/1.0.15) | 1.0.15 | MIT OR Apache-2.0 |
| 间接 | [ppv-lite86](https://crates.io/crates/ppv-lite86/0.2.21) | 0.2.21 | MIT OR Apache-2.0 |
| 间接 | [proc-macro2](https://crates.io/crates/proc-macro2/1.0.101) | 1.0.101 | MIT OR Apache-2.0 |
| 间接 | [quote](https://crates.io/crates/quote/1.0.40) | 1.0.40 | MIT OR Apache-2.0 |
| 间接 | [radium](https://crates.io/crates/radium/0.7.0) | 0.7.0 | MIT |
| 间接 | [rand](https://crates.io/crates/rand/0.9.5) | 0.9.5 | MIT OR Apache-2.0 |
| 间接 | [rand_chacha](https://crates.io/crates/rand_chacha/0.9.0) | 0.9.0 | MIT OR Apache-2.0 |
| 间接 | [rand_core](https://crates.io/crates/rand_core/0.9.5) | 0.9.5 | MIT OR Apache-2.0 |
| 间接 | [riscv](https://crates.io/crates/riscv/0.15.0) | 0.15.0 | ISC |
| 间接 | [riscv-macros](https://crates.io/crates/riscv-macros/0.3.0) | 0.3.0 | MIT OR Apache-2.0 |
| 间接 | [riscv-pac](https://crates.io/crates/riscv-pac/0.2.0) | 0.2.0 | ISC |
| 间接 | [sbi-spec](https://crates.io/crates/sbi-spec/0.0.7) | 0.0.7 | MulanPSL-2.0 OR MIT |
| 间接 | [scopeguard](https://crates.io/crates/scopeguard/1.2.0) | 1.2.0 | MIT OR Apache-2.0 |
| 间接 | [smallvec](https://crates.io/crates/smallvec/1.15.1) | 1.15.1 | MIT OR Apache-2.0 |
| 间接 | [stable_deref_trait](https://crates.io/crates/stable_deref_trait/1.2.1) | 1.2.1 | MIT OR Apache-2.0 |
| 间接 | [strsim](https://crates.io/crates/strsim/0.10.0) | 0.10.0 | MIT |
| 间接 | [syn](https://crates.io/crates/syn/1.0.109) | 1.0.109 | MIT OR Apache-2.0 |
| 间接 | [syn](https://crates.io/crates/syn/2.0.106) | 2.0.106 | MIT OR Apache-2.0 |
| 间接 | [syn](https://crates.io/crates/syn/3.0.12) | 3.0.12 | MIT OR Apache-2.0 |
| 间接 | [tap](https://crates.io/crates/tap/1.0.1) | 1.0.1 | MIT |
| 间接 | [thiserror](https://crates.io/crates/thiserror/2.0.16) | 2.0.16 | MIT OR Apache-2.0 |
| 间接 | [thiserror-impl](https://crates.io/crates/thiserror-impl/2.0.16) | 2.0.16 | MIT OR Apache-2.0 |
| 间接 | [unicode-ident](https://crates.io/crates/unicode-ident/1.0.19) | 1.0.19 | (MIT OR Apache-2.0) AND Unicode-3.0 |
| 间接 | [unwinding](https://crates.io/crates/unwinding/0.2.10) | 0.2.10 | MIT OR Apache-2.0 |
| 间接 | [wyz](https://crates.io/crates/wyz/0.5.1) | 0.5.1 | MIT |
| 间接 | [zero](https://crates.io/crates/zero/0.1.3) | 0.1.3 | Apache-2.0 OR MIT |
| 间接 | [zerocopy-derive](https://crates.io/crates/zerocopy-derive/0.8.66) | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT |
