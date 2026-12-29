//! smoltcp Ethernet tokens backed by the course VirtIO-net queues.
use crate::devices::Net;
use alloc::{vec, vec::Vec};
use smoltcp::{
    phy::{self, Device, DeviceCapabilities, Medium},
    time::Instant,
};

const MTU: usize = 1514;

pub(super) struct Ethernet {
    nic: Net,
    input: Vec<u8>,
    output: Vec<u8>,
    pub rx: u64,
    pub tx: u64,
    pub failed: bool,
    pub budget: usize,
}
impl Ethernet {
    pub fn new(nic: Net) -> Self {
        Self {
            nic,
            input: vec![0; MTU],
            output: vec![0; MTU],
            rx: 0,
            tx: 0,
            failed: false,
            budget: 0,
        }
    }
    pub fn flush(&mut self) {
        self.failed |= self.nic.flush().is_err();
    }
    pub fn drain(&mut self) {
        self.failed |= self.nic.drain().is_err();
    }
}
// Each token borrows a disjoint scratch buffer until smoltcp consumes it.
pub(super) struct Rx<'a>(&'a [u8]);
pub(super) struct Tx<'a> {
    nic: &'a mut Net,
    buf: &'a mut [u8],
    count: &'a mut u64,
    failed: &'a mut bool,
}

impl Device for Ethernet {
    type RxToken<'a> = Rx<'a>;
    type TxToken<'a> = Tx<'a>;
    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = MTU;
        caps
    }
    fn receive(&mut self, _: Instant) -> Option<(Rx<'_>, Tx<'_>)> {
        if self.budget == 0 || self.failed {
            return None;
        }
        match self.nic.receive(&mut self.input) {
            Ok(Some(n)) => {
                self.budget -= 1;
                self.rx += 1;
                Some((
                    Rx(&self.input[..n]),
                    Tx {
                        nic: &mut self.nic,
                        buf: &mut self.output,
                        count: &mut self.tx,
                        failed: &mut self.failed,
                    },
                ))
            }
            Ok(None) => None,
            Err(_) => {
                self.failed = true;
                None
            }
        }
    }
    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> {
        if self.failed {
            None
        } else {
            Some(Tx {
                nic: &mut self.nic,
                buf: &mut self.output,
                count: &mut self.tx,
                failed: &mut self.failed,
            })
        }
    }
}
impl phy::RxToken for Rx<'_> {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(self.0)
    }
}
impl phy::TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let data = &mut self.buf[..len];
        let result = f(data);
        if self.nic.send(data).is_ok() {
            *self.count += 1;
        } else {
            *self.failed = true;
        }
        result
    }
}
