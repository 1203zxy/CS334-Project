use alloc::collections::VecDeque;
use alloc::vec;
use alloc::string::String;

use ostd::mm::{Frame, FrameAllocOptions, HasPaddr, VmIo};
use ostd::sync::Mutex;
use ostd::task::Task;
use sbi_rt::Physical;
use spin::Once;

use crate::devices::virtio::{Buffer, Device};

const RX_CAP: usize = 4096;

struct VirtConsole {
    device: Device,
    rx: VecDeque<u8>,
}

static VIRT: Mutex<Option<VirtConsole>> = Mutex::new(None);
static INIT: Once<()> = Once::new();
static RECEIVE_BUFFER: Once<Frame<()>> = Once::new();

pub fn init() {
    INIT.call_once(|| {
        if let Ok(mut device) = Device::find(3) {
            if device.start(0, 2).is_ok()
                && device.submit(0, &[Buffer::output(0, RX_CAP)]).is_ok()
            {
                *VIRT.lock() = Some(VirtConsole {
                    device,
                    rx: VecDeque::new(),
                });
            }
        }
    });
}

pub fn has_virtio() -> bool {
    VIRT.lock().is_some()
}

/// Non-blocking check for pending input. On a virtio console this also
/// pulls an in-flight receive buffer into the local queue.
pub fn input_ready() -> bool {
    let mut guard = VIRT.lock();
    let Some(console) = guard.as_mut() else {
        return false;
    };
    if !console.rx.is_empty() {
        return true;
    }
    match console.device.poll(0) {
        Ok(Some(len)) => {
            if len > 0 {
                let mut buf = vec![0u8; len.min(RX_CAP)];
                if console.device.get(0, 0, &mut buf).is_ok() {
                    console.rx.extend(buf);
                }
            }
            let _ = console.device.submit(0, &[Buffer::output(0, RX_CAP)]);
            !console.rx.is_empty()
        }
        _ => false,
    }
}

/// Reads one byte from the virtio-console if available, otherwise from SBI.
pub fn receive_byte() -> Option<u8> {
    {
        let mut guard = VIRT.lock();
        if let Some(console) = guard.as_mut() {
            if let Some(byte) = console.rx.pop_front() {
                return Some(byte);
            }
            match console.device.poll(0) {
                Ok(Some(len)) => {
                    if len > 0 {
                        let mut buf = vec![0u8; len.min(RX_CAP)];
                        if console.device.get(0, 0, &mut buf).is_ok() {
                            console.rx.extend(buf);
                        }
                    }
                    let _ = console.device.submit(0, &[Buffer::output(0, RX_CAP)]);
                    return console.rx.pop_front();
                }
                Ok(None) => return None,
                Err(_) => return None,
            }
        }
    }

    let frame =
        RECEIVE_BUFFER.call_once(|| FrameAllocOptions::new().alloc_frame().unwrap());
    let addr = frame.paddr();
    let received = sbi_rt::console_read(Physical::new(1, addr, 0));
    if received.is_err() || received.value == 0 {
        None
    } else {
        frame.read_val::<u8>(0).ok()
    }
}

/// Writes bytes to the guest console: virtio-console when present, UART otherwise.
pub fn write_bytes(bytes: &[u8]) {
    if VIRT.lock().is_none() {
        ostd::early_print!("{}", String::from_utf8_lossy(bytes));
        return;
    }

    let mut offset = 0;
    while offset < bytes.len() {
        let len = (bytes.len() - offset).min(RX_CAP);
        loop {
            enum Submit {
                Done,
                Busy,
                Failed,
            }
            let state = {
                let mut guard = VIRT.lock();
                match guard.as_mut() {
                    Some(console) => {
                        if console.device.busy(1) {
                            Submit::Busy
                        } else {
                            match console
                                .device
                                .put(1, 0, &bytes[offset..offset + len])
                                .and_then(|_| {
                                    console
                                        .device
                                        .submit(1, &[Buffer::input(0, len)])
                                }) {
                                Ok(()) => Submit::Done,
                                Err(_) => Submit::Failed,
                            }
                        }
                    }
                    None => Submit::Failed,
                }
            };
            match state {
                Submit::Done => break,
                Submit::Busy => Task::yield_now(),
                Submit::Failed => {
                    ostd::early_print!("{}", String::from_utf8_lossy(&bytes[offset..]));
                    return;
                }
            }
        }
        loop {
            let polled = {
                let mut guard = VIRT.lock();
                match guard.as_mut() {
                    Some(console) => console.device.poll(1),
                    None => Ok(Some(0)),
                }
            };
            match polled {
                Ok(Some(_)) => break,
                Ok(None) => Task::yield_now(),
                Err(_) => return,
            }
        }
        offset += len;
    }
}
