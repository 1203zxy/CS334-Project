use ostd::mm::{Frame, FrameAllocOptions, HasPaddr, VmIo};
use sbi_rt::Physical;
use spin::Once;

static RECEIVE_BUFFER: Once<Frame<()>> = Once::new();

pub fn receive_byte() -> Option<u8> {
    let frame = RECEIVE_BUFFER.call_once(|| FrameAllocOptions::new().alloc_frame().unwrap());
    let addr = frame.paddr();
    let received = sbi_rt::console_read(Physical::new(1, addr, 0));
    if received.is_err() || received.value == 0 { None } else { frame.read_val::<u8>(0).ok() }
}
