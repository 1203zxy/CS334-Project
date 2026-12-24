# Ext4 存储与复验

## 实现与来源

课程进程入口在 RamFS 根目录下挂载单个 VirtIO-blk 设备，挂载点为 `/disk`。例如用户程序的 `/disk/tests/rw` 在镜像内对应 `/tests/rw`。如果工作目录要求使用磁盘而设备缺失或挂载失败，启动会报错。Lab14 Shell 保留原有的只读 Ext2 路径。

- [rsext4 0.9.2](https://crates.io/crates/rsext4/0.9.2) 来自 [Starry-OS/rsext4](https://github.com/Starry-OS/rsext4)，采用 Apache-2.0 许可。通过 Cargo 引入，版本及校验和见 Cargo.lock。使用其 Ext4 磁盘格式、目录、区段分配、块缓存、元数据校验和日志实现。首次离线构建前需要缓存该依赖及 bitflags 2.13.2。
- 本项目在 `src/drivers/blk.rs` 中适配 BlockIo，按 512 字节扇区检查传输范围，复用课程驱动的读写和 FLUSH 请求。`src/fs/ext4.rs` 将文件系统接入 Inode 接口，提供 QEMU virt RTC 时间、错误转换、挂载锁、打开文件的 inode 复用及孤儿回收。
- 同一挂载实例的操作由可睡眠互斥锁串行化。删除或覆盖仍有打开引用的文件后，保留零链接 inode。在最后一个引用释放后，创建、删除、重命名、同步或卸载时回收。当前 fsync 和 fdatasync 都触发整个卷的同步。该选择便于验证持久性，可能增加频繁提交的开销。

## 复验

在课程环境的项目根目录运行以下命令。使用隔离环境时，在每条命令前加本机的启动器路径。

```bash
scripts/build.sh
python3 tests/ext4_reboot.py
scripts/selftest.sh compat --group files
scripts/selftest.sh compat --group identity
```

重启测试使用新建的 128 MiB 镜像和 4 KiB 文件系统块，需要 strace、e2fsprogs 和交叉 GCC。第一次启动写入跨块数据、扩展文件、定位写入、同步并跨目录重命名。第二次使用同一镜像，检查内容、零填充、EOF、权限、所有者和大小。每次正常关机后用 e2fsck -fn 只读检查镜像，并通过 debugfs 与宿主机独立生成的内容逐字节比较。

在 `results/ext4-reboot-*/` 查看 write.log、read.log、sync.trace、write.fsck 和 read.fsck。跟踪记录验证宿主机对镜像的同步成功，不能据此推断每个系统调用与宿主机刷盘一一对应。兼容用例串口日志应包含 `VFS /disk backend=ext4 virtio-blk`。

本轮覆盖正常卸载后的持久化。SQLite 事务、同步、性能数据及权限回归见[SQLite 性能与存储复验](B性能与安全复验.md)。异常断电恢复和符号链接仍需单独验证。
