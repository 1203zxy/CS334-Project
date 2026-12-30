//! Explicit opt-in guest checks on a private mount, before launching the shell.
use super::{
    file_table::{FileEntry, FileTable},
    ramfs::RamFS,
    util::{FileInode, PathString},
    *,
};
use InodeType::{Directory, File};

fn check_permissions(root: &Arc<dyn Inode>) -> Result<()> {
    let owner = Credentials { uid: 1000, gid: 10 };
    let group = Credentials { uid: 1001, gid: 10 };
    let other = Credentials { uid: 1002, gid: 20 };
    let file = root.create_with("perms", File, Permissions { owner, mode: 0o640 })?;
    owner.check(file.as_ref(), 6)?;
    group.check(file.as_ref(), 4)?;
    assert_eq!(
        group.check(file.as_ref(), 2).unwrap_err().code,
        Errno::EACCES
    );
    assert_eq!(
        other.check(file.as_ref(), 4).unwrap_err().code,
        Errno::EACCES
    );

    // Select exactly one class, even when a less specific class has more rights.
    file.chmod(0o024)?;
    assert_eq!(
        owner.check(file.as_ref(), 2).unwrap_err().code,
        Errno::EACCES
    );
    assert_eq!(
        group.check(file.as_ref(), 4).unwrap_err().code,
        Errno::EACCES
    );
    other.check(file.as_ref(), 4)?;
    root.unlink("perms", false)
}

pub(super) fn run() -> Result<()> {
    let root = RamFS::new().root_inode();
    check_permissions(&root)?;
    let dir = root.create("dir", Directory)?;
    let sub = dir.create("sub", Directory)?;
    let path = PathString::new("/dir//./sub/../file".into());
    let node = path.create(root.clone(), File)?;
    assert!(Arc::ptr_eq(&node, &path.lookup(root.clone())?));
    assert_eq!(
        path.create(root.clone(), File).err().unwrap().code,
        Errno::EEXIST
    );
    assert_eq!(root.unlink("dir", true).unwrap_err().code, Errno::ENOTEMPTY);
    assert_eq!(
        root.rename("dir", sub.clone(), "cycle").unwrap_err().code,
        Errno::EINVAL
    );
    assert_eq!(
        dir.rename("file", RamFS::new().root_inode(), "x")
            .unwrap_err()
            .code,
        Errno::EXDEV
    );
    dir.rename("file", sub.clone(), "moved")?;
    assert_eq!(sub.entries()?, alloc::vec![("moved".into(), File)]);
    assert!(Arc::ptr_eq(&node, &sub.lookup("moved")?));
    let mut table = FileTable::new();
    let file = Arc::new(FileInode::open(node.clone(), true, true, 0));
    let fd = table.insert(FileEntry::new(file.clone()))?;
    assert_eq!(file.write(VmReader::from(&b"abc"[..]).to_fallible())?, 3);
    let alias = table.dup(fd, 0, true)?;
    let mut child = table.duplicate();
    child.close_on_exec();
    assert!(child.get(alias).is_none() && table.get(alias).is_some());
    let shared = child.get(fd).unwrap().file();
    assert_eq!(shared.seek(-2, 2)?, 1);
    assert_eq!(table.get(alias).unwrap().file().seek(0, 1)?, 1);
    let independent = FileInode::open(node.clone(), true, false, 0);
    assert_eq!(independent.seek(0, 1)?, 0);
    assert_eq!(
        independent
            .write(VmReader::from(&b"x"[..]).to_fallible())
            .unwrap_err()
            .code,
        Errno::EBADF
    );
    let other = table.insert(FileEntry::new(Arc::new(independent)))?;
    table.dup3(fd, other, false)?;
    assert_eq!(table.len(), 3);
    assert!(Arc::ptr_eq(
        table.get(fd).unwrap().file(),
        table.get(other).unwrap().file()
    ));
    table.close(fd);
    assert_eq!(table.dup(alias, 0, false)?, fd);
    let old = sub.create("old", File)?;
    sub.rename("moved", sub.clone(), "old")?;
    assert!(!Arc::ptr_eq(&old, &sub.lookup("old")?));
    sub.unlink("old", false)?;
    assert!(sub.lookup("moved").is_err());
    dir.unlink("sub", true)?;
    assert_eq!(sub.create("lost", File).err().unwrap().code, Errno::ENOENT);
    root.unlink("dir", true)?;
    assert_eq!(
        table.dup3(alias, alias, false).unwrap_err().code,
        Errno::EINVAL
    );
    assert_eq!(table.dup(-1, 0, false).unwrap_err().code, Errno::EBADF);
    assert_eq!(file.seek(-1, 0).unwrap_err().code, Errno::EINVAL);
    let mut buf = [0u8; 5];
    assert_eq!(shared.read(VmWriter::from(&mut buf[..]).to_fallible())?, 2);
    assert_eq!(&buf[..2], b"bc");
    // A transfer sampled position 1 before the alias advanced it to 3.
    // Completing that transfer must not add another two bytes.
    file.commit_sendfile(1, 3)?;
    assert_eq!(shared.seek(0, 1)?, 3);
    assert_eq!(file.read(VmWriter::from(&mut buf[..]).to_fallible())?, 0);
    node.truncate(1)?;
    file.seek(3, 0)?;
    file.write(VmReader::from(&b"z"[..]).to_fallible())?;
    let append = FileInode::open(node.clone(), false, true, util::O_APPEND);
    append.write(VmReader::from(&b"!"[..]).to_fallible())?;
    assert_eq!(node.metadata()?.size, 5);
    assert_eq!(
        node.read_at(0, VmWriter::from(&mut buf[..]).to_fallible())?,
        5
    );
    assert_eq!(&buf, b"a\0\0z!");
    Ok(())
}
