//! smoltcp Ethernet tokens backed by the course VirtIO-net queues.
use crate::devices::Net;
use alloc::{vec, vec::Vec};
use smoltcp::{
    phy::{self, Device, DeviceCapabilities, Medium},
    time::Instant,
};

pub(super) struct Ethernet {
    nic: Net,
    frame: Vec<u8>,
    pub rx: u64,
    pub tx: u64,
    pub failed: bool,
    pub budget: usize,
}
impl Ethernet {
    pub fn new(nic: Net) -> Self {
        Self {
            nic,
            frame: vec![0; 1514],
            rx: 0,
            tx: 0,
            failed: false,
            budget: 0,
        }
    }
}
pub(super) struct Rx(Vec<u8>);
pub(super) struct Tx<'a>(&'a mut Ethernet);

impl Device for Ethernet {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;
    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = 1514;
        caps
    }
    fn receive(&mut self, _: Instant) -> Option<(Rx, Tx<'_>)> {
        if self.budget == 0 || self.failed {
            return None;
        }
        match self.nic.receive(&mut self.frame) {
            Ok(Some(n)) => {
                self.budget -= 1;
                self.rx += 1;
                Some((Rx(self.frame[..n].to_vec()), Tx(self)))
            }
            Ok(None) => None,
            Err(_) => {
                self.failed = true;
                None
            }
        }
    }
    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> {
        if self.failed { None } else { Some(Tx(self)) }
    }
}
impl phy::RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}
impl phy::TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let data = &mut self.0.frame[..len];
        let result = f(data);
        if self.0.nic.send(data).is_ok() {
            self.0.tx += 1;
        } else {
            self.0.failed = true;
        }
        result
    }
}
