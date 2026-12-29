// SPDX-License-Identifier: MPL-2.0
pub(crate) mod virtio;

use core::sync::atomic::{AtomicU32, Ordering};
use ostd::{
    arch::irq::{IRQ_CHIP, InterruptSourceInFdt, MappedIrqLine},
    boot::boot_info,
    irq::IrqLine,
    mm::VmIoOnce,
    task::Task,
    timer::Jiffies,
};
use virtio::{Buffer, Device, packets::{PacketQueue, SLOTS, STRIDE}};
pub(crate) use virtio::Error;

type Result<T> = core::result::Result<T, Error>;
pub(crate) const SECTOR: usize = 512;
pub(crate) const MAX_TRANSFER: usize = 4096;

enum Request<'a> {
    Read(&'a mut [u8]),
    Write(&'a [u8]),
    Flush,
}

const TEST_SECTOR: u64 = 8;
const PATTERN: [u8; SECTOR] = {
    let mut data = [0; SECTOR];
    let mut i = 0;
    while i < SECTOR {
        data[i] = (i as u8).wrapping_mul(53).wrapping_add(17) ^ ((i >> 8) as u8);
        i += 1;
    }
    data
};

pub(crate) struct Block {
    device: Device,
    capacity: u64,
}

impl Block {
    pub(crate) fn capacity(&self) -> u64 { self.capacity }
    pub(crate) fn open() -> Result<Self> {
        let mut device = Device::find(2)?;
        device.start(1 << 9, 1)?; // VIRTIO_BLK_F_FLUSH is required by this course.
        let lo = device.io.read_once::<u32>(0x100).map_err(|_| Error::Io)?;
        let hi = device.io.read_once::<u32>(0x104).map_err(|_| Error::Io)?;
        Ok(Self { device, capacity: (u64::from(hi) << 32) | u64::from(lo) })
    }

    /// Read one 512-byte sector. Length and capacity errors are rejected before DMA.
    pub(crate) fn read_sector(&mut self, sector: u64, data: &mut [u8]) -> Result<()> {
        if data.len() != SECTOR {
            return Err(Error::Bounds);
        }
        self.read_sectors(sector, data)
    }

    /// Write one sector from the caller's slice.
    pub(crate) fn write_sector(&mut self, sector: u64, data: &[u8]) -> Result<()> {
        if data.len() != SECTOR {
            return Err(Error::Bounds);
        }
        self.write_sectors(sector, data)
    }

    pub(crate) fn read_sectors(&mut self, sector: u64, data: &mut [u8]) -> Result<()> {
        self.request(sector, Request::Read(data))
    }

    pub(crate) fn write_sectors(&mut self, sector: u64, data: &[u8]) -> Result<()> {
        self.request(sector, Request::Write(data))
    }

    /// Issue VIRTIO_BLK_T_FLUSH and wait for its status.
    pub(crate) fn flush(&mut self) -> Result<()> {
        self.request(0, Request::Flush)
    }

    fn request(&mut self, sector: u64, request: Request<'_>) -> Result<()> {
        let (kind, len) = match &request {
            Request::Read(buf) => (0u32, buf.len()),
            Request::Write(buf) => (1, buf.len()),
            Request::Flush => (4, 0),
        };
        if kind != 4 && (len == 0 || len > MAX_TRANSFER || len % SECTOR != 0
            || sector.checked_add((len / SECTOR) as u64).is_none_or(|end| end > self.capacity))
        {
            return Err(Error::Bounds);
        }
        let mut header = [0; 16];
        header[..4].copy_from_slice(&kind.to_le_bytes());
        header[8..].copy_from_slice(&sector.to_le_bytes());
        self.device.put(0, 0, &header)?;
        self.device.put(0, 16, &[0xff])?;
        let head = Buffer::input(0, 16);
        let status = Buffer::output(16, 1);
        let expected = match &request {
            Request::Read(_) => {
                self.device.submit(0, &[head, Buffer::output(32, len), status])?;
                len + 1
            }
            Request::Write(buffer) => {
                self.device.put(0, 32, buffer)?;
                self.device.submit(0, &[head, Buffer::input(32, len), status])?;
                1
            }
            Request::Flush => {
                self.device.submit(0, &[head, status])?;
                1
            }
        };
        let completed = self.device.wait(0)?;
        let mut returned = [0xff];
        self.device.get(0, 16, &mut returned)?;
        match returned[0] {
            0 => (),
            1 => return Err(Error::Io),
            2 => return Err(Error::Unsupported),
            _ => return Err(Error::Protocol),
        }
        if completed != expected {
            return Err(Error::Protocol);
        }
        if let Request::Read(buffer) = request {
            self.device.get(0, 32, buffer)?;
        }
        Ok(())
    }
}

fn block(mode: &str) -> Result<()> {
    let mut block = Block::open()?;
    let mut before = [0u8; SECTOR];
    let mut multi = [0u8; MAX_TRANSFER + SECTOR];
    if block.read_sectors(0, &mut []) != Err(Error::Bounds)
        || block.read_sectors(0, &mut multi) != Err(Error::Bounds)
        || block.read_sectors(0, &mut multi[..SECTOR + 1]) != Err(Error::Bounds)
        || block.read_sectors(u64::MAX, &mut multi[..MAX_TRANSFER]) != Err(Error::Bounds)
        || block.read_sectors(block.capacity.saturating_sub(1), &mut multi[..MAX_TRANSFER])
            != Err(Error::Bounds)
        || block.read_sector(TEST_SECTOR, &mut before[..SECTOR - 1]) != Err(Error::Bounds)
        || block.read_sector(block.capacity, &mut before) != Err(Error::Bounds)
    {
        return Err(Error::Protocol);
    }
    block.read_sector(TEST_SECTOR, &mut before)?;
    match mode {
        "write" if before == [0; SECTOR] => {
            block.write_sector(TEST_SECTOR, &PATTERN)?;
            block.flush()?;
            block.read_sector(TEST_SECTOR, &mut before)?;
        }
        "read" => {}
        _ => return Err(Error::Protocol),
    }
    if before != PATTERN {
        return Err(Error::Protocol);
    }
    ostd::early_println!("FINAL blk mode={} sector={} bounds=1", mode, TEST_SECTOR);
    Ok(())
}

static NET_IRQS: AtomicU32 = AtomicU32::new(0);
const NET_HEADER: usize = 12;
const FRAME_MAX: usize = 1514;
const FRAME_MIN: usize = 14;
const PROBE_LEN: usize = 64;
pub(crate) const MAC: [u8; 6] = [2, 0, 0, 0, 5, 2];
const PEER: [u8; 6] = [2, 0, 0, 0, 5, 1];
const ETHERTYPE: [u8; 2] = [0x88, 0xb5];

const _: () = assert!(NET_HEADER + FRAME_MAX <= STRIDE);

/// One teaching NIC. The device resets before its mapped IRQ is dropped.
pub(crate) struct Net {
    device: Device,
    _mapped: MappedIrqLine,
    last_irq: u32,
    rx: PacketQueue,
    tx: PacketQueue,
}

impl Net {
    pub(crate) fn open(parent: u32) -> Result<Self> {
        let mut device = Device::find(1)?;
        device.start(1 << 5, 2)?; // No merge, checksum, or segmentation offload.
        let io = device.io.clone();
        let mut line = IrqLine::alloc().map_err(|_| Error::Io)?;
        line.on_active(move |_| {
            if let Ok(status) = io.read_once::<u32>(0x60) {
                if status & 1 != 0 {
                    NET_IRQS.fetch_add(1, Ordering::Release);
                }
                let _ = io.write_once(0x64, &status);
            }
        });
        let mapped = IRQ_CHIP.get().ok_or(Error::Absent)?
            .map_fdt_pin_to(InterruptSourceInFdt { interrupt_parent: parent, arguments: [device.irq] }, line)
            .map_err(|_| Error::Io)?;
        let last_irq = NET_IRQS.load(Ordering::Acquire);
        let mut rx = PacketQueue::new(0, true);
        for slot in 0..SLOTS {
            rx.post(&device, slot, NET_HEADER + FRAME_MAX)?;
            // These TX slots are never writable by the device. No offloads.
            device.put(1, slot * STRIDE, &[0; NET_HEADER])?;
        }
        rx.flush(&device)?;
        Ok(Self {
            device,
            _mapped: mapped,
            last_irq,
            rx,
            tx: PacketQueue::new(1, false),
        })
    }

    pub(crate) fn flush(&mut self) -> Result<()> {
        self.rx.flush(&self.device)?;
        self.tx.flush(&self.device)
    }

    pub(crate) fn drain(&mut self) -> Result<()> {
        self.tx.wait_tx(&self.device, true)
    }

    /// Queue a frame without waiting for its individual completion.
    pub(crate) fn send(&mut self, frame: &[u8]) -> Result<()> {
        if !(FRAME_MIN..=FRAME_MAX).contains(&frame.len()) {
            return Err(Error::Bounds);
        }
        if self.tx.free_slot().is_none() {
            self.tx.wait_tx(&self.device, false)?;
        }
        let slot = self.tx.free_slot().ok_or(Error::Protocol)?;
        self.device.put(1, slot * STRIDE + NET_HEADER, frame)?;
        self.tx.post(&self.device, slot, NET_HEADER + frame.len())
    }

    /// The caller supplies frame capacity. Pending input returns Ok(None).
    pub(crate) fn receive(&mut self, buffer: &mut [u8]) -> Result<Option<usize>> {
        if buffer.len() < FRAME_MAX {
            return Err(Error::Bounds);
        }
        let seen = NET_IRQS.load(Ordering::Acquire);
        if seen == self.last_irq {
            return Ok(None);
        }
        // A single IRQ can cover multiple frames. Mark it consumed only
        // after observing an empty used ring, not after the first frame.
        let Some((slot, bytes)) = self.rx.pop(&self.device)? else {
            self.last_irq = seen;
            return Ok(None);
        };
        let n = bytes.checked_sub(NET_HEADER).ok_or(Error::Protocol)?;
        if !(FRAME_MIN..=FRAME_MAX).contains(&n) {
            return Err(Error::Protocol);
        }
        self.device.get(0, slot * STRIDE + NET_HEADER, &mut buffer[..n])?;
        self.rx.post(&self.device, slot, NET_HEADER + FRAME_MAX)?;
        Ok(Some(n))
    }
}

fn net(parent: u32) -> Result<()> {
    let mut nic = Net::open(parent)?;
    if nic.send(&[0; FRAME_MIN - 1]) != Err(Error::Bounds)
        || nic.send(&[0; FRAME_MAX + 1]) != Err(Error::Bounds)
        || nic.receive(&mut [0; FRAME_MAX - 1]) != Err(Error::Bounds)
    {
        return Err(Error::Protocol);
    }
    ostd::early_println!("FINAL net ready irq={}", nic.device.irq);
    let deadline = Jiffies::elapsed().as_u64() + 12_000;
    let mut received = [0u8; FRAME_MAX];
    loop {
        if Jiffies::elapsed().as_u64() >= deadline {
            return Err(Error::Timeout);
        }
        let Some(n) = nic.receive(&mut received)? else { Task::yield_now(); continue };
        nic.flush()?;
        if n == PROBE_LEN && received[..6] == MAC && received[6..12] == PEER
            && received[12..14] == ETHERTYPE
        {
            received[..6].copy_from_slice(&PEER);
            received[6..12].copy_from_slice(&MAC);
            for byte in &mut received[14..n] {
                *byte ^= 0xa5;
            }
            nic.send(&received[..n])?;
            nic.drain()?;
            ostd::early_println!("FINAL net rx={} tx={} irq_seen={} bounds=1",
                n, n, NET_IRQS.load(Ordering::Acquire));
            return Ok(());
        }
    }
}

pub(crate) fn probe() {
    for argument in boot_info().kernel_cmdline.split_ascii_whitespace() {
        if let Some(mode) = argument.strip_prefix("final_blk=") {
            block(mode).expect("VirtIO-blk probe");
        }
        if let Some(parent) = argument.strip_prefix("final_net=") {
            net(parent.parse().expect("PLIC phandle")).expect("VirtIO-net probe");
        }
    }
}
