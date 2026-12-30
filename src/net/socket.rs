use super::*;
use crate::{
    fs::{FileLike, POLLERR, POLLHUP, POLLIN, POLLOUT},
    process::current_process,
};
use ostd::mm::{FallibleVmRead, VmReader, VmWriter};
use smoltcp::wire::{IpAddress, IpEndpoint};

const NONBLOCK: u32 = 0x800;
const RDHUP: i16 = 0x2000;
const ANY: Addr = Addr::new(Ip::UNSPECIFIED, 0);

pub struct Socket(Mutex<Inner>, u64);

enum Mode {
    Idle,
    Listening(Vec<Handle>),
    Stream(Handle),
}

struct Inner {
    mode: Mode,
    binding: Option<Arc<Addr>>,
    local: Addr,
    peer: Option<Addr>,
    nonblock: bool,
    read_closed: bool,
    write_closed: bool,
    connecting: bool,
    error: Option<Errno>,
    edges: [u64; 2],
    reuse: bool,
    nodelay: bool,
    keepalive: bool,
}
fn address(endpoint: IpEndpoint) -> Addr {
    let IpAddress::Ipv4(ip) = endpoint.addr;
    Addr::new(ip, endpoint.port)
}
fn connected(t: &Tcp) -> bool {
    matches!(t.state(), State::Established | State::CloseWait)
}
impl Inner {
    fn new(nonblock: bool) -> Self {
        Self {
            mode: Mode::Idle,
            binding: None,
            local: ANY,
            peer: None,
            nonblock,
            read_closed: false,
            write_closed: false,
            connecting: false,
            error: None,
            edges: [0; 2],
            reuse: false,
            nodelay: false,
            keepalive: false,
        }
    }
    fn bind(&mut self, n: &mut Network, addr: Addr) -> Result<()> {
        if self.binding.is_some() || !matches!(self.mode, Mode::Idle) {
            return Err(Error::new(Errno::EINVAL));
        }
        let binding = n.reserve(addr)?;
        self.local = *binding;
        self.binding = Some(binding);
        Ok(())
    }
    fn configure(&self, t: &mut Tcp) {
        t.set_nagle_enabled(!self.nodelay);
        t.set_keep_alive(
            self.keepalive
                .then_some(smoltcp::time::Duration::from_secs(60)),
        );
    }
    fn refresh(&mut self, n: &mut Network) {
        if let Mode::Listening(pool) = &self.mode {
            for &h in pool {
                let ip = n.links[h.0].ip;
                let t = n.tcp(h);
                if t.state() == State::Closed {
                    let _ = t.listen(Addr::new(ip, self.local.port()));
                }
            }
        }
        if let Mode::Stream(h) = self.mode {
            if h.0 != 0 && n.ethernet.as_ref().is_none_or(|dev| dev.failed) {
                self.error = Some(Errno::ENETDOWN);
                self.connecting = false;
                return;
            }
            let t = n.tcp(h);
            if self.connecting && connected(t) {
                self.connecting = false;
                t.set_timeout(None);
            } else if t.state() == State::Closed && !(self.read_closed && self.write_closed) {
                self.error = if self.connecting {
                    Some(Errno::ECONNREFUSED)
                } else if self.write_closed {
                    None
                } else {
                    Some(Errno::ECONNRESET)
                };
                self.connecting = false;
                self.read_closed = true;
                self.write_closed = true;
            }
        }
    }
    fn stream<'a>(&mut self, n: &'a mut Network) -> Result<&'a mut Tcp<'static>> {
        if let Some(error) = self.error.take() {
            return Err(Error::new(error));
        }
        let Mode::Stream(h) = self.mode else {
            return Err(Error::new(Errno::ENOTCONN));
        };
        if self.connecting {
            return Err(Error::new(Errno::EAGAIN));
        }
        Ok(n.tcp(h))
    }
    fn ready(&self, n: &mut Network) -> i16 {
        match &self.mode {
            Mode::Idle => POLLHUP | POLLOUT,
            Mode::Listening(pool) => {
                if pool.iter().any(|&h| connected(n.tcp(h))) {
                    POLLIN
                } else {
                    0
                }
            }
            Mode::Stream(h) => {
                let t = n.tcp(*h);
                if self.connecting {
                    return 0;
                }
                let mut bits = 0;
                if self.error.is_some() {
                    bits |= POLLERR;
                }
                if t.can_recv() {
                    bits |= POLLIN;
                }
                if self.read_closed || !t.may_recv() {
                    bits |= POLLIN | RDHUP;
                }
                if self.write_closed || t.can_send() {
                    bits |= POLLOUT;
                }
                if self.write_closed && (self.read_closed || !t.may_recv()) {
                    bits |= POLLHUP;
                }
                bits
            }
        }
    }
}
impl Socket {
    pub fn new(nonblock: bool) -> Self {
        Self(Mutex::new(Inner::new(nonblock)), crate::fs::next_io_ino())
    }

    // Lock order: open file, then protocol stack. Never park a waiter with either held.
    fn with<T>(&self, f: impl FnOnce(&mut Inner, &mut Network) -> T) -> T {
        let mut s = self.0.lock();
        let mut n = network().lock();
        n.loopback();
        s.refresh(&mut n);
        f(&mut s, &mut n)
    }

    fn wait<T>(
        &self,
        dontwait: bool,
        mut f: impl FnMut(&mut Inner, &mut Network) -> Result<T>,
    ) -> Result<T> {
        // Nonblocking calls perform one attempt. Only blocking calls need
        // the wait queue and its signal/deadline checks.
        if dontwait || self.0.lock().nonblock {
            return self.with(f);
        }
        let proc = current_process();
        let space = proc.memory_space();
        events::wait(&proc, None, || {
            self.with(|s, n| {
                space.vm_space().activate();
                match f(s, n) {
                    Err(e) if e.code == Errno::EAGAIN => Ok(None),
                    other => other.map(Some),
                }
            })
        })?
        .ok_or(Error::new(Errno::EAGAIN))
    }
    pub fn bind(&self, addr: Addr) -> Result<()> {
        self.with(|s, n| s.bind(n, addr))
    }
    pub fn listen(&self, backlog: i32) -> Result<()> {
        self.with(|s, n| {
            if matches!(s.mode, Mode::Stream(_)) {
                return Err(Error::new(Errno::EINVAL));
            }
            if s.binding.is_none() {
                s.bind(n, ANY)?;
            }
            // Each passive smoltcp socket handles one handshake. Refill on accept.
            let count = backlog.clamp(1, 16) as usize;
            let mut pool = match &mut s.mode {
                Mode::Listening(existing) => core::mem::take(existing),
                _ => Vec::new(),
            };
            let mut extra = Vec::new();
            for (i, link) in n.links.iter().enumerate() {
                if s.local.ip().is_unspecified() || *s.local.ip() == link.ip {
                    let allocated = pool.iter().filter(|h| h.0 == i).count();
                    extra.extend(core::iter::repeat_n(i, count.saturating_sub(allocated)));
                }
            }
            if let Err(err) = n.room(extra.len()) {
                if !pool.is_empty() {
                    s.mode = Mode::Listening(pool);
                }
                return Err(err);
            }
            for i in extra {
                match n.links[i].listener(s.local.port()) {
                    Ok(handle) => pool.push(Handle(i, handle)),
                    Err(err) => {
                        for h in pool {
                            n.links[h.0].sockets.remove(h.1);
                        }
                        s.mode = Mode::Idle;
                        return Err(err);
                    }
                }
            }
            s.mode = Mode::Listening(pool);
            Ok(())
        })
    }

    pub fn accept(&self, nonblock: bool) -> Result<Self> {
        self.wait(false, |s, n| {
            let Mode::Listening(pool) = &mut s.mode else {
                return Err(Error::new(Errno::EINVAL));
            };
            for slot in pool.iter_mut() {
                let h = *slot;
                let t = n.tcp(h);
                if !connected(t) {
                    continue;
                }
                let mut child = Inner::new(nonblock);
                child.mode = Mode::Stream(h);
                child.local = t
                    .local_endpoint()
                    .map(address)
                    .ok_or(Error::new(Errno::ECONNABORTED))?;
                child.peer = t.remote_endpoint().map(address);
                // A reusable listener may be rebound while its accepted peers drain.
                child.reuse = s.reuse;
                if !s.reuse {
                    child.binding = s.binding.clone();
                }
                child.nodelay = s.nodelay;
                child.keepalive = s.keepalive;
                child.configure(t);
                n.room(1)?;
                slot.1 = n.links[h.0].listener(s.local.port())?;
                if !pool.iter().any(|&h| connected(n.tcp(h))) {
                    s.edges[0] = s.edges[0].wrapping_add(1);
                }
                return Ok(Self(Mutex::new(child), crate::fs::next_io_ino()));
            }
            Err(Error::new(Errno::EAGAIN))
        })
    }
    pub fn connect(&self, mut remote: Addr) -> Result<()> {
        if remote.ip().is_unspecified() {
            remote.set_ip(Ip::LOCALHOST);
        }
        let nonblock = self.with(|s, n| {
            if s.connecting {
                return Err(Error::new(Errno::EALREADY));
            }
            if !matches!(s.mode, Mode::Idle) {
                return Err(Error::new(Errno::EISCONN));
            }
            let i = usize::from(!remote.ip().is_loopback());
            let ip = n.links.get(i).ok_or(Error::new(Errno::ENETUNREACH))?.ip;
            if !s.local.ip().is_unspecified() && *s.local.ip() != ip {
                return Err(Error::new(Errno::ENETUNREACH));
            }
            if i == 1
                && !n.links[i]
                    .iface
                    .ip_addrs()
                    .iter()
                    .any(|cidr| cidr.contains_addr(&(*remote.ip()).into()))
            {
                return Err(Error::new(Errno::ENETUNREACH));
            }
            n.room(1)?;
            if s.binding.is_none() {
                s.bind(n, Addr::new(ip, 0))?;
            }
            s.local.set_ip(ip);
            let mut t = new_tcp();
            s.configure(&mut t);
            t.set_timeout(Some(smoltcp::time::Duration::from_secs(30)));
            let link = &mut n.links[i];
            t.connect(link.iface.context(), remote, s.local)
                .map_err(|_| Error::new(Errno::EINVAL))?;
            s.mode = Mode::Stream(Handle(i, link.sockets.add(t)));
            s.connecting = true;
            s.peer = Some(remote);
            Ok(s.nonblock)
        })?;
        if nonblock {
            return Err(Error::new(Errno::EINPROGRESS));
        }
        self.wait(false, |s, n| s.stream(n).map(|_| ()))
    }
    pub fn available(&self) -> Result<i32> {
        self.with(|s, n| match s.mode {
            Mode::Stream(h) => Ok(n.tcp(h).recv_queue() as i32),
            Mode::Idle => Ok(0),
            Mode::Listening(_) => Err(Error::new(Errno::EINVAL)),
        })
    }
    pub fn local(&self) -> Addr {
        self.0.lock().local
    }
    pub fn peer(&self) -> Result<Addr> {
        self.with(|s, n| {
            s.stream(n)?;
            s.peer.ok_or(Error::new(Errno::ENOTCONN))
        })
    }
    pub fn shutdown(&self, how: usize) -> Result<()> {
        if how > 2 {
            return Err(Error::new(Errno::EINVAL));
        }
        self.with(|s, n| {
            let tcp = s.stream(n)?;
            if how != 1 {
                s.read_closed = true;
            }
            if how != 0 {
                s.write_closed = true;
                tcp.close();
            }
            Ok::<_, Error>(())
        })?;
        events::notify();
        Ok(())
    }
    pub fn send(&self, mut src: VmReader, dontwait: bool) -> Result<usize> {
        if src.remain() == 0 {
            return Ok(0);
        }
        self.wait(dontwait, |s, n| {
            let tcp = s.stream(n)?;
            if !tcp.may_send() {
                return Err(Error::new(Errno::EPIPE));
            }
            if !tcp.can_send() {
                return Err(Error::new(Errno::EAGAIN));
            }
            let count = tcp
                .send(|buf| copied(src.read_fallible(&mut VmWriter::from(buf))))
                .map_err(|_| Error::new(Errno::EPIPE))??;
            if !tcp.can_send() {
                s.edges[1] = s.edges[1].wrapping_add(1);
            }
            Ok(count)
        })
    }
    pub fn receive(&self, mut dst: VmWriter, dontwait: bool, peek: bool) -> Result<usize> {
        self.receive_many(core::slice::from_mut(&mut dst), dontwait, peek)
    }
    fn receive_many(&self, dst: &mut [VmWriter], dontwait: bool, peek: bool) -> Result<usize> {
        if dst.iter().all(|w| w.avail() == 0) {
            return Ok(0);
        }
        self.wait(dontwait, |s, n| {
            let tcp = s.stream(n)?;
            if s.read_closed || !tcp.may_recv() {
                return Ok(0);
            }
            if !tcp.can_recv() {
                return Err(Error::new(Errno::EAGAIN));
            }
            let count = tcp
                .recv(|buf| {
                    let result = crate::fs::scatter(dst, buf);
                    let count = result.as_ref().copied().unwrap_or(0);
                    (if peek { 0 } else { count }, result)
                })
                .map_err(|_| Error::new(Errno::ECONNRESET))??;
            if !tcp.can_recv() {
                s.edges[0] = s.edges[0].wrapping_add(1);
            }
            Ok(count)
        })
    }
    pub fn option(&self, level: usize, name: usize, value: Option<i32>) -> Result<i32> {
        self.with(|s, n| {
            let flag = match (level, name) {
                (1, 2) => &mut s.reuse,
                (1, 9) => &mut s.keepalive,
                (6, 1) => &mut s.nodelay,
                (1, 3) if value.is_none() => return Ok(1),
                (1, 4) if value.is_none() => return Ok(s.error.take().map_or(0, |e| e as i32)),
                (1, 7 | 8) if value.is_none() => return Ok(BUFFER as i32),
                (1, 30) if value.is_none() => {
                    return Ok(matches!(s.mode, Mode::Listening(_)) as i32);
                }
                _ => return Err(Error::new(Errno::ENOPROTOOPT)),
            };
            if let Some(v) = value {
                *flag = v != 0;
            }
            let result = *flag as i32;
            if let Mode::Stream(h) = s.mode {
                s.configure(n.tcp(h));
            }
            Ok(result)
        })
    }
}

// A failed user copy must not consume or enqueue bytes beyond its successful prefix.
fn copied<E>(r: core::result::Result<usize, (E, usize)>) -> (usize, Result<usize>) {
    match r {
        Err((_, 0)) => (0, Err(Error::new(Errno::EFAULT))),
        Ok(n) | Err((_, n)) => (n, Ok(n)),
    }
}
impl FileLike for Socket {
    fn special(&self) -> Option<crate::fs::Special> { Some(crate::fs::Special::Socket(self.1)) }
    fn available_bytes(&self) -> Result<i32> { self.available() }
    fn read_vectored(&self, mut dst: Vec<VmWriter>) -> Result<usize> {
        self.receive_many(&mut dst, false, false)
    }
    fn as_socket(&self) -> Option<&Self> {
        Some(self)
    }
    fn access_flags(&self) -> u32 {
        2 | if self.0.lock().nonblock { NONBLOCK } else { 0 }
    }
    fn set_status_flags(&self, flags: u32) -> Result<()> {
        self.0.lock().nonblock = flags & NONBLOCK != 0;
        Ok(())
    }
    fn read(&self, dst: VmWriter) -> Result<usize> {
        self.receive(dst, false, false)
    }
    fn write(&self, src: VmReader) -> Result<usize> {
        self.send(src, false)
    }
    fn poll_ready(&self, mask: i16) -> i16 {
        self.poll_snapshot(mask).0
    }
    fn poll_snapshot(&self, mask: i16) -> (i16, [u64; 2]) {
        self.with(|s, n| (s.ready(n) & (mask | POLLERR | POLLHUP), s.edges))
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let s = self.0.get_mut();
        let mut n = network().lock();
        match core::mem::replace(&mut s.mode, Mode::Idle) {
            Mode::Idle => (),
            Mode::Listening(pool) => {
                for h in pool {
                    n.links[h.0].sockets.remove(h.1);
                }
            }
            Mode::Stream(h) => {
                n.tcp(h).close();
                n.links[h.0]
                    .closing
                    .push((h.1, now() + smoltcp::time::Duration::from_secs(30)));
            }
        }
    }
}
