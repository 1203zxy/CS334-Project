# BusyBox 与 SQLite speedtest1 工件

`resources/build/final/` 保存交叉构建方法、BusyBox 配置和固定的 SQLite 测试源码。固定二进制位于 `resources/bin/`，摘要见 `resources/binaries.json`。`resources/agent/sh` 与 `resources/bin/busybox` 字节相同。

从可信入口获取下面的归档，将它们放入单独的输入目录并使用表中的文件名。脚本解包前核对归档和 `speedtest1.c` 的 SHA-256。

| 归档 | 版本 | SHA-256 |
| --- | --- | --- |
| `busybox.tar.bz2` | [BusyBox 1.36.1](https://busybox.net/downloads/busybox-1.36.1.tar.bz2) | `b8cc24c9574d809e7279c3be349795c5d5ceb6fdf19ca709f80cde50e47de314` |
| `sqlite.tar.gz` | [SQLite 3.54.1 amalgamation](https://sqlite.org/2026/sqlite-autoconf-3540100.tar.gz) | `926ef8d3eab93fbf6e06011901273eec076b25594a4e1cdadd50c987f4f6d64e` |

从工程顶层在 Linux 上执行 `bash resources/build/final/build.sh 输入目录 输出目录`。使用 GNU RISC-V64 GCC 13.3、glibc 2.39 和 GNU Make。BusyBox 包含任务使用的 ash、文件工具和常用 applet，实际配置见 [busybox.config](../../resources/build/final/busybox.config)，程序版本行包含构建时间。SQLite 使用 [3.54.1 的 speedtest1](https://github.com/sqlite/sqlite/blob/version-3.54.1/test/speedtest1.c)，采用静态链接、`-O2`、`SQLITE_THREADSAFE=0`。

BusyBox 按 [GPL-2.0](../../resources/build/final/BUSYBOX-LICENSE) 分发，SQLite 源码为公有领域。
