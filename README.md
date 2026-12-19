# OSTD 期末项目学生起点 v2

从 Lab14 的 Shell、进程、虚拟内存和 Ext2 开始，用 OSDK/OSTD 0.19.0 为 RISC-V64 QEMU 开发 Linux 用户程序运行环境。期末验收用同一内核运行 BusyBox、SQLite、nginx 和 pi-rs。

文档按用途分为 `docs/主要文档/` 和 `docs/参考文档/`。先阅读主要文档，开发过程中按需查阅参考资料。

## 主要文档

| 阅读顺序 | 文档 | 内容 |
| --- | --- | --- |
| 1 | [项目任务书](docs/主要文档/项目任务书.md) | 项目目标、任务、评分和课程安排。 |
| 2 | [环境与测试](docs/主要文档/环境与测试.md) | 安装固定工具、构建并运行 Lab14 基线。 |
| 3 | [公开验收](docs/主要文档/公开验收.md) | 兼容、应用和线程测试命令与通过条件。 |
| 4 | [性能测量](docs/主要文档/性能测量.md) | 统一 benchmark 的运行和结果统计方法。 |
| 5 | [提交与复验](docs/主要文档/提交与复验.md) | 打包源码与 Git 历史，恢复并复验提交。 |

## 参考文档

| 按需查阅 | 文档 |
| --- | --- |
| 规划实现顺序 | [分步开发](docs/参考文档/分步开发.md) |
| 运行与演示应用 | [应用与演示](docs/参考文档/应用与演示.md) |
| 实现编程助手与多核线程 | [pi-rs 与双核](docs/参考文档/pi-rs与双核.md) |
| 查询版本和资源 | [版本与来源](docs/参考文档/版本.md)、[应用与测试资源](docs/参考文档/应用与测试资源.md) |
| 研究应用构建 | [pi-rs 资源与构建](docs/参考文档/pi-rs资源与构建.md)、[BusyBox 与 speedtest1 构建](docs/参考文档/BusyBox与speedtest1构建.md) |
| 查询兼容用例来源 | [gVisor 用例来源](docs/参考文档/gVisor用例来源.md) |

安全保障按任务书中的五项原则完成设计、实现与检查。

## 包内内容

| 包内内容 | 位置 |
| --- | --- |
| 固定版本、工具、负载和校验值 | `versions.json`、`rust-toolchain.toml`、`Cargo.lock` |
| BusyBox、SQLite、nginx 和 speedtest1 二进制 | `resources/bin/` |
| pi-rs 二进制、解释器和运行库 | `resources/agent/` |
| 六组 gVisor 兼容用例及源码 | `tests/compat/formal.json`、`tests/compat/gvisor/` |
| 应用配置与测试逻辑 | `tests/apps/`、`tests/course_session.py`、`tests/final_apps.py`、`tests/agent_case.py` |
| 统一性能测试脚本 | `tools/perf-sqlite.sh`、`tools/network-apps.sh`，命令见[性能测量](docs/主要文档/性能测量.md) |
