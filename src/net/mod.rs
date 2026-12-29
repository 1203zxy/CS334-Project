//! IPv4 interfaces for local TCP and the private course TAP.
mod device;
mod socket;
pub use socket::Socket;

use crate::{
    devices,
    error::{Errno, Error, Result},
    fs::events,
};
use alloc::{
    sync::{Arc, Weak},
    vec,
    vec::Vec,
};
use core::net::{Ipv4Addr as Ip, SocketAddrV4 as Addr};
use device::Ethernet;
use ostd::{sync::Mutex, timer::Jiffies};
use smoltcp::{
    iface::{Config, Interface, PollResult, SocketHandle, SocketSet},
    phy::{Device, Loopback, Medium},
    socket::tcp::{Socket as Tcp, State},
    time::Instant,
    wire::{EthernetAddress, HardwareAddress, IpCidr},
};

static NETWORK: spin::Once<Mutex<Network>> = spin::Once::new();

const MAX_TCP: usize = 256;
const BUFFER: usize = 16384;

fn now() -> Instant {
    Instant::from_millis(Jiffies::elapsed().as_duration().as_millis() as i64)
}

struct Link {
    ip: Ip,
    iface: Interface,
    sockets: SocketSet<'static>,
    closing: Vec<(SocketHandle, Instant)>,
}
impl Link {
    fn new(dev: &mut impl Device, hw: HardwareAddress, ip: Ip, prefix: u8) -> Self {
        let mut config = Config::new(hw);
        config.random_seed = crate::drivers::rtc::realtime()
            .unwrap_or_default()
            .as_nanos() as u64;
        let mut iface = Interface::new(config, dev, now());
        iface.update_ip_addrs(|addrs| {
            let _ = addrs.push(IpCidr::new(ip.into(), prefix));
        });
        Self {
            ip,
            iface,
            sockets: SocketSet::new(Vec::new()),
            closing: Vec::new(),
        }
    }
    fn poll(&mut self, dev: &mut impl Device) -> bool {
        let time = now();
        let result = self.iface.poll(time, dev, &mut self.sockets);
        self.closing.retain(|&(h, until)| {
            let state = self.sockets.get::<Tcp>(h).state();
            if matches!(state, State::Closed | State::TimeWait) || time >= until {
                self.sockets.remove(h);
                false
            } else {
                true
            }
        });
        matches!(result, PollResult::SocketStateChanged)
    }
    fn listener(&mut self, port: u16) -> Result<SocketHandle> {
        let mut socket = new_tcp();
        // Ports have been reserved and are nonzero before creating listener slots.
        // Allow an application response to carry the ACK on external links.
        if !self.ip.is_loopback() {
            socket.set_ack_delay(Some(smoltcp::time::Duration::from_millis(5)));
        }
        socket
            .listen(Addr::new(self.ip, port))
            .map_err(|_| Error::new(Errno::EINVAL))?;
        Ok(self.sockets.add(socket))
    }
}
fn new_tcp() -> Tcp<'static> {
    let buffer = || smoltcp::socket::tcp::SocketBuffer::new(vec![0; BUFFER]);
    let mut tcp = Tcp::new(buffer(), buffer());
    tcp.set_ack_delay(None);
    tcp.set_nagle_enabled(false);
    tcp
}

#[derive(Clone, Copy)]
struct Handle(usize, SocketHandle);
struct Network {
    links: Vec<Link>,
    local: Loopback,
    ethernet: Option<Ethernet>,
    bound: Vec<Weak<Addr>>,
    next_port: u16,
}
impl Network {
    fn new() -> Self {
        let mut local = Loopback::new(Medium::Ip);
        let lo = Link::new(&mut local, HardwareAddress::Ip, Ip::LOCALHOST, 8);
        Self {
            local,
            links: vec![lo],
            ethernet: None,
            bound: Vec::new(),
            next_port: 49152,
        }
    }
    fn reserve(&mut self, mut addr: Addr) -> Result<Arc<Addr>> {
        if !addr.ip().is_unspecified() && !self.links.iter().any(|l| l.ip == *addr.ip()) {
            return Err(Error::new(Errno::EADDRNOTAVAIL));
        }
        self.bound.retain(|b| b.strong_count() != 0);
        let dynamic = addr.port() == 0;
        for _ in 49152..=u16::MAX {
            if dynamic {
                addr.set_port(self.next_port);
                self.next_port = self.next_port.checked_add(1).unwrap_or(49152);
            }
            if !self.bound.iter().filter_map(Weak::upgrade).any(|a| {
                a.port() == addr.port()
                    && (a.ip().is_unspecified()
                        || addr.ip().is_unspecified()
                        || a.ip() == addr.ip())
            }) {
                let binding = Arc::new(addr);
                self.bound.push(Arc::downgrade(&binding));
                return Ok(binding);
            }
            if !dynamic {
                break;
            }
        }
        Err(Error::new(Errno::EADDRINUSE))
    }
    fn room(&self, additional: usize) -> Result<()> {
        if self
            .links
            .iter()
            .map(|l| l.sockets.iter().count())
            .sum::<usize>()
            + additional
            > MAX_TCP
        {
            Err(Error::new(Errno::ENOBUFS))
        } else {
            Ok(())
        }
    }
    fn tcp(&mut self, h: Handle) -> &mut Tcp<'static> {
        self.links[h.0].sockets.get_mut(h.1)
    }
    fn loopback(&mut self) -> bool {
        if self.links[0].sockets.iter().next().is_none() {
            return false;
        }
        let mut changed = false;
        // Egress of one pass is ingress of the next. Bound work per turn.
        for _ in 0..8 {
            if !self.links[0].poll(&mut self.local) {
                break;
            }
            changed = true;
        }
        changed
    }
}
fn network() -> &'static Mutex<Network> {
    NETWORK.call_once(|| Mutex::new(Network::new()))
}

pub fn attach(parent: u32, cidr: &[u8]) -> Result<()> {
    let invalid = || Error::new(Errno::EINVAL);
    let (ip, prefix) = core::str::from_utf8(cidr)
        .ok()
        .and_then(|s| s.split_once('/'))
        .ok_or_else(invalid)?;
    let ip: Ip = ip.parse().map_err(|_| invalid())?;
    let prefix: u8 = prefix.parse().map_err(|_| invalid())?;
    if prefix > 32
        || ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || ip.is_broadcast()
    {
        return Err(invalid());
    }
    let mut eth = Ethernet::new(devices::Net::open(parent).map_err(|_| Error::new(Errno::ENODEV))?);
    let link = Link::new(
        &mut eth,
        HardwareAddress::Ethernet(EthernetAddress(devices::MAC)),
        ip,
        prefix,
    );
    let mut net = network().lock();
    net.links.push(link);
    net.ethernet = Some(eth);
    Ok(())
}

// Run device work from the BSP idle task, never from interrupt context.
// This also drives retransmission and FIN processing without a waiting caller.
pub fn service() {
    let Some(mut net) = NETWORK.get().and_then(|n| n.try_lock()) else {
        return;
    };
    let mut changed = net.loopback();
    let Network {
        links, ethernet, ..
    } = &mut *net;
    if let Some(dev) = ethernet {
        dev.budget = 32;
        changed |= links[1].poll(dev);
        dev.flush();
    }
    drop(net);
    if changed {
        events::notify();
    }
}

pub fn finish(stopped: bool) {
    if let Some(net) = NETWORK.get() {
        let mut net = net.lock();
        if let Some(mut dev) = net.ethernet.take() {
            // Allow queued application data to reach its peer before poweroff.
            let deadline = now() + smoltcp::time::Duration::from_secs(2);
            let link = &mut net.links[1];
            loop {
                dev.budget = 32;
                link.poll(&mut dev);
                dev.flush();
                if dev.failed
                    || now() >= deadline
                    || !link.closing.iter().any(|(h, _)| {
                        matches!(
                            link.sockets.get::<Tcp>(*h).state(),
                            State::FinWait1 | State::LastAck | State::Closing
                        )
                    })
                {
                    break;
                }
                ostd::task::Task::yield_now();
            }
            dev.drain();
            if dev.failed {
                ostd::early_println!("TRIAL virtio-net queue failure");
                return;
            }
            ostd::early_println!(
                "TRIAL ipv4 virtio-net rx={} tx={} stop={}",
                dev.rx,
                dev.tx,
                stopped as u8
            );
        }
    }
}
