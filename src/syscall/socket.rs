//! Linux RV64 IPv4 stream sockets and connected Unix socket pairs. sockaddr_in uses native family and network port.
use super::{
    SyscallReturn,
    vfs::{copy_from_user, copy_to_user},
};
use crate::{
    error::{Errno, Error, Result},
    fs::file_table::FileEntry,
    net::Socket,
    process::Process,
};
use alloc::sync::Arc;
use core::net::{Ipv4Addr, SocketAddrV4 as Addr};

const AF_UNIX: usize = 1;
const SEQPACKET: usize = 5;
const AF_INET: usize = 2;
const STREAM: usize = 1;
const NONBLOCK: usize = 0x800;
const CLOEXEC: usize = 0x80000;
const PEEK: usize = 2;
const DONTWAIT: usize = 0x40;
const NOSIGNAL: usize = 0x4000;

fn read_addr(proc: &Arc<Process>, ptr: usize, len: usize) -> Result<Addr> {
    if len < 16 {
        return Err(Error::new(Errno::EINVAL));
    }
    let mut bytes = [0; 16];
    copy_from_user(proc, ptr, &mut bytes)?;
    if u16::from_ne_bytes([bytes[0], bytes[1]]) != AF_INET as u16 {
        return Err(Error::new(Errno::EAFNOSUPPORT));
    }
    let ip = Ipv4Addr::new(bytes[4], bytes[5], bytes[6], bytes[7]);
    Ok(Addr::new(ip, u16::from_be_bytes([bytes[2], bytes[3]])))
}

fn copy_option(
    proc: &Arc<Process>,
    ptr: usize,
    lenptr: usize,
    value: &[u8],
    full_len: bool,
) -> Result<()> {
    let mut len = [0; 4];
    copy_from_user(proc, lenptr, &mut len)?;
    let size = i32::from_ne_bytes(len);
    if size < 0 {
        return Err(Error::new(Errno::EINVAL));
    }
    let n = value.len().min(size as usize);
    copy_to_user(proc, ptr, &value[..n])?;
    let actual = if full_len { value.len() } else { n };
    copy_to_user(proc, lenptr, &(actual as u32).to_ne_bytes())
}

fn write_addr(proc: &Arc<Process>, ptr: usize, lenptr: usize, addr: Addr) -> Result<()> {
    let mut bytes = [0; 16];
    bytes[..2].copy_from_slice(&(AF_INET as u16).to_ne_bytes());
    bytes[2..4].copy_from_slice(&addr.port().to_be_bytes());
    bytes[4..8].copy_from_slice(&addr.ip().octets());
    copy_option(proc, ptr, lenptr, &bytes, true)
}

fn install(proc: &Process, socket: Socket, flags: usize) -> Result<SyscallReturn> {
    let mut entry = FileEntry::new(Arc::new(socket));
    entry.cloexec = flags & CLOEXEC != 0;
    let fd = proc.file_table().insert(entry)?;
    Ok(SyscallReturn(fd as isize))
}

pub fn dispatch(n: usize, args: [usize; 6], proc: &Arc<Process>) -> Result<SyscallReturn> {
    let [fd, b, c, d, e, f] = args;
    if n == 199 {
        if fd != AF_UNIX {
            return Err(Error::new(Errno::EAFNOSUPPORT));
        }
        let kind = b & !(NONBLOCK | CLOEXEC);
        if !matches!(kind, STREAM | SEQPACKET) {
            return Err(Error::new(Errno::EINVAL));
        }
        if c != 0 {
            return Err(Error::new(Errno::EPROTONOSUPPORT));
        }
        let [left, right] =
            crate::fs::local::LocalSocket::pair(kind == SEQPACKET, b as u32).map(|s| {
                let mut entry = FileEntry::new(s);
                entry.cloexec = b & CLOEXEC != 0;
                entry
            });
        return super::pipe::install_pair(d, left, right, proc);
    }
    if n == 198 {
        if fd != AF_INET {
            return Err(Error::new(Errno::EAFNOSUPPORT));
        }
        if b & !(NONBLOCK | CLOEXEC) != STREAM {
            return Err(Error::new(Errno::EINVAL));
        }
        if !matches!(c, 0 | 6) {
            return Err(Error::new(Errno::EPROTONOSUPPORT));
        }
        return install(proc, Socket::new(b & NONBLOCK != 0), b);
    }
    let file = proc
        .file_table()
        .get(fd as i32)
        .ok_or(Error::new(Errno::EBADF))?
        .file()
        .clone();
    if let Some(local) = file.as_local() {
        let space = proc.memory_space();
        let vm = space.vm_space();
        let fault = |_| Error::new(Errno::EFAULT);
        let nowait = d & DONTWAIT != 0;
        let count = match n {
            206 if e == 0 && d & !(DONTWAIT | NOSIGNAL) == 0 => {
                local.send(vm.reader(b, c).map_err(fault)?, nowait)?
            }
            207 if d & !(DONTWAIT | PEEK) == 0 => {
                local.receive(vm.writer(b, c).map_err(fault)?, nowait, d & PEEK != 0)?
            }
            210 if b > 2 => return Err(Error::new(Errno::EINVAL)),
            210 => return Err(Error::new(Errno::EOPNOTSUPP)),
            _ => return Err(Error::new(Errno::EOPNOTSUPP)),
        };
        return Ok(SyscallReturn(count as isize));
    }
    let s = file.as_socket().ok_or(Error::new(Errno::ENOTSOCK))?;
    match n {
        200 => s.bind(read_addr(proc, b, c)?)?,
        201 => s.listen(b as i32)?,
        202 | 242 => {
            let flags = if n == 242 { d } else { 0 };
            if flags & !(NONBLOCK | CLOEXEC) != 0 {
                return Err(Error::new(Errno::EINVAL));
            }
            let child = s.accept(flags & NONBLOCK != 0)?;
            if b != 0 {
                write_addr(proc, b, c, child.peer()?)?;
            }
            return install(proc, child, flags);
        }
        203 => s.connect(read_addr(proc, b, c)?)?,
        204 => write_addr(proc, b, c, s.local())?,
        205 => write_addr(proc, b, c, s.peer()?)?,
        206 | 207 => {
            let count = transfer(proc, s, n == 206, b, c, d)?;
            if n == 207 && e != 0 {
                write_addr(proc, e, f, s.peer()?)?;
            }
            return Ok(SyscallReturn(count as isize));
        }
        208 => {
            if e < 4 {
                return Err(Error::new(Errno::EINVAL));
            }
            let mut value = [0; 4];
            copy_from_user(proc, d, &mut value)?;
            s.option(b, c, Some(i32::from_ne_bytes(value)))?;
        }
        209 => {
            let value = s.option(b, c, None)?;
            copy_option(proc, d, e, &value.to_ne_bytes(), false)?;
        }
        210 => s.shutdown(b)?,
        211 | 212 => return message(proc, s, n == 211, b, c),
        _ => return Err(Error::new(Errno::ENOSYS)),
    }
    Ok(SyscallReturn(0))
}

fn transfer(
    proc: &Arc<Process>,
    s: &Socket,
    send: bool,
    ptr: usize,
    len: usize,
    flags: usize,
) -> Result<usize> {
    let space = proc.memory_space();
    let vm = space.vm_space();
    vm.activate();
    let fault = |_| Error::new(Errno::EFAULT);
    let nowait = flags & DONTWAIT != 0;
    if send {
        if flags & !(DONTWAIT | NOSIGNAL | 0x8000) != 0 {
            return Err(Error::new(Errno::EOPNOTSUPP));
        }
        s.send(vm.reader(ptr, len).map_err(fault)?, nowait)
    } else {
        if flags & !(DONTWAIT | PEEK) != 0 {
            return Err(Error::new(Errno::EOPNOTSUPP));
        }
        s.receive(
            vm.writer(ptr, len).map_err(fault)?,
            nowait,
            flags & PEEK != 0,
        )
    }
}

// RV64 msghdr: name, namelen/padding, iov, iovlen, control, controllen, flags/padding.
fn message(
    proc: &Arc<Process>,
    s: &Socket,
    send: bool,
    ptr: usize,
    flags: usize,
) -> Result<SyscallReturn> {
    let mut header = [0; 56];
    copy_from_user(proc, ptr, &mut header)?;
    let word = |i: usize| usize::from_ne_bytes(header[i..i + 8].try_into().unwrap());
    let iov = word(16);
    let count = word(24);
    if count > 1024 {
        return Err(Error::new(Errno::EMSGSIZE));
    }
    if (send && word(40) != 0) || (!send && flags & PEEK != 0 && count > 1) {
        return Err(Error::new(Errno::EOPNOTSUPP));
    }
    let mut total = 0;
    for i in 0..count {
        let mut data = [0; 16];
        let at = iov.checked_add(16 * i).ok_or(Error::new(Errno::EFAULT))?;
        copy_from_user(proc, at, &mut data)?;
        let base = usize::from_ne_bytes(data[..8].try_into().unwrap());
        let len = usize::from_ne_bytes(data[8..].try_into().unwrap());
        if len == 0 {
            continue;
        }
        let flags = if total == 0 { flags } else { flags | DONTWAIT };
        match transfer(proc, s, send, base, len, flags) {
            Ok(n) => {
                total += n;
                if n < len {
                    break;
                }
            }
            Err(_) if total > 0 => break,
            Err(e) => return Err(e),
        }
    }
    if !send {
        header[8..12].fill(0);
        header[40..52].fill(0);
        copy_to_user(proc, ptr, &header)?;
    }
    Ok(SyscallReturn(total as isize))
}
