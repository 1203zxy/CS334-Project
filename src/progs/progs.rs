pub fn init() {
    super::USER_PROGS.call_once(|| {
        let mut programs = alloc::collections::BTreeMap::new();
        programs.insert("basics_probe", include_bytes!("../../.build/user/basics_probe").as_slice());
        programs.insert("exec", include_bytes!("../../.build/user/exec").as_slice());
        programs.insert("exec_leaf", include_bytes!("../../.build/user/exec_leaf").as_slice());
        programs.insert("ext2_probe", include_bytes!("../../.build/user/ext2_probe").as_slice());
        programs.insert("fork", include_bytes!("../../.build/user/fork").as_slice());
        programs.insert("fork_exec_time", include_bytes!("../../.build/user/fork_exec_time").as_slice());
        programs.insert("fork_time", include_bytes!("../../.build/user/fork_time").as_slice());
        programs.insert("fork_time_loop", include_bytes!("../../.build/user/fork_time_loop").as_slice());
        programs.insert("hello_world", include_bytes!("../../.build/user/hello_world").as_slice());
        programs.insert("init_proc", include_bytes!("../../.build/user/init_proc").as_slice());
        programs.insert("mmap_anon_test", include_bytes!("../../.build/user/mmap_anon_test").as_slice());
        programs.insert("mmap_test", include_bytes!("../../.build/user/mmap_test").as_slice());
        programs.insert("pipe", include_bytes!("../../.build/user/pipe").as_slice());
        programs.insert("ramfs", include_bytes!("../../.build/user/ramfs").as_slice());
        programs.insert("read_ext2_file", include_bytes!("../../.build/user/read_ext2_file").as_slice());
        programs.insert("read_stdin", include_bytes!("../../.build/user/read_stdin").as_slice());
        programs.insert("reparent", include_bytes!("../../.build/user/reparent").as_slice());
        programs.insert("rr_test", include_bytes!("../../.build/user/rr_test").as_slice());
        programs.insert("shell", include_bytes!("../../.build/user/shell").as_slice());
        programs.insert("wait", include_bytes!("../../.build/user/wait").as_slice());
        programs
    });
}
