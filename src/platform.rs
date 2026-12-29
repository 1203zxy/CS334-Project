// SPDX-License-Identifier: MPL-2.0

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use ostd::{
    boot::smp, cpu::{CpuId, num_cpus}, mm::VmSpace,
    power::{ExitCode, poweroff}, sync::{SpinLock, WaitQueue},
    task::{Task, TaskOptions}, timer::{Jiffies, register_callback_on_cpu},
};
use crate::{scheduler, user};

const ROUNDS: u64 = 4096;
static AP_IDLE: AtomicBool = AtomicBool::new(false);
static AP_TASK: SpinLock<Option<Arc<Task>>> = SpinLock::new(None);
static RAM: SpinLock<Option<Arc<VmSpace>>> = SpinLock::new(None);
static TICKS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static CONTENTION: SpinLock<u64> = SpinLock::new(0);
static PAYLOAD: AtomicU64 = AtomicU64::new(0);
static STAGE: AtomicU32 = AtomicU32::new(0);
static WAITERS: WaitQueue = WaitQueue::new();
static WAKES: AtomicU64 = AtomicU64::new(0);

#[ostd::main]
fn start() {
    ostd::log::set_max_level(ostd::log::LevelFilter::Warning);
    assert!((1..=2).contains(&num_cpus()), "probe supports 1 or 2 CPUs");
    scheduler::init();
    register_callback_on_cpu(crate::syscall::futex::tick);
    register_callback_on_cpu(crate::fs::events::notify);
    ostd::mm::fault::inject_user_page_fault_handler(|_| Err(()));
    let space = Arc::new(VmSpace::new());
    user::map_tlb_page(&space, 0x34);
    *RAM.lock() = Some(space);
    smp::register_ap_entry(secondary);
    spawn(0, primary);
}

fn secondary() {
    let cpu = u32::from(scheduler::current_cpu());
    assert_eq!(cpu, 1);
    let worker = spawn(cpu, remote);
    *AP_TASK.lock() = Some(worker);
}

fn spawn(cpu: u32, f: fn()) -> Arc<Task> {
    register_callback_on_cpu(move || {
        let observed = u32::from(scheduler::current_cpu());
        assert_eq!(observed, cpu);
        TICKS[cpu as usize].fetch_add(1, Relaxed);
    });
    let target = CpuId::new(cpu);
    let worker = TaskOptions::new(f).data(target).spawn().expect("probe task");
    TaskOptions::new(move || loop {
        if cpu == 0 { crate::net::service(); }
        if cpu == 1 && STAGE.load(Acquire) >= 3 && !AP_IDLE.load(Relaxed) {
            AP_IDLE.store(true, Release);
        }
        Task::yield_now();
    }).data(target).spawn().expect("diagnostic idle task");
    worker
}

fn shared() -> Arc<VmSpace> {
    RAM.lock().as_ref().unwrap().clone()
}

fn publish(stage: u32) {
    STAGE.store(stage, Release);
    WAKES.fetch_add(WAITERS.wake_all() as u64, Relaxed);
}

fn wait(stage: u32) {
    WAITERS.wait_until(|| (STAGE.load(Acquire) >= stage).then_some(()));
}

fn count(cpu: u32) {
    assert_eq!(u32::from(scheduler::current_cpu()), cpu);
    for _ in 0..ROUNDS {
        *CONTENTION.lock() += 1;
        COUNTS[cpu as usize].fetch_add(1, Relaxed);
    }
}

fn tlb_value(space: &VmSpace, expected: u8) {
    let mut sample = [0];
    assert!(user::read_user(space, user::TLB_ADDRESS, &mut sample));
    assert_eq!(sample[0], expected);
}

fn run_user(cpu: u32) {
    let outcome = user::load(user::PROBE, cpu).expect("static RV64 Linux ELF").run();
    assert!(matches!(outcome, user::Stop::Exit(code) if code == 40 + cpu as usize), "{outcome:?}");
    assert_eq!(u32::from(scheduler::current_cpu()), cpu);
    ostd::early_println!("FINAL user cpu={} exit={} fp=1 atomic=1 tp=1 efault=1", cpu, cpu + 40);
}

fn remote() {
    let space = shared();
    space.activate();
    tlb_value(&space, 0x34);
    count(1);
    publish(1);
    wait(2);
    assert_eq!(PAYLOAD.load(Acquire), 0x2341);
    tlb_value(&space, 0x91);
    run_user(1);
    // Retire the temporary user page table on this CPU before returning to idle.
    space.activate();
    PAYLOAD.store(0x6123, Release);
    publish(3);
}

fn primary() {
    let cpus = num_cpus();
    ostd::early_println!("FINAL boot cpus={}", cpus);
    let start = Jiffies::elapsed().as_u64();
    let space = shared();
    space.activate();
    tlb_value(&space, 0x34);
    count(0);
    if cpus == 2 {
        wait(1);
    }
    user::unmap_tlb_page(&space);
    let mut unmapped = [0];
    assert!(!user::read_user(&space, user::TLB_ADDRESS, &mut unmapped));
    user::map_tlb_page(&space, 0x91);
    tlb_value(&space, 0x91);
    if cpus == 2 {
        // Observe the AP worker removed from its runqueue before publishing
        // the condition that wakes it. The sleep/wake proof is independent of host speed.
        let remote = AP_TASK.lock().as_ref().unwrap().clone();
        while remote.schedule_info().cpu.get().is_some() {
            Task::yield_now();
        }
        PAYLOAD.store(0x2341, Release);
        publish(2);
        wait(3);
        assert_eq!(PAYLOAD.load(Acquire), 0x6123);
        assert!(WAKES.load(Relaxed) > 0, "no task woken");
    }
    if cpus == 2 {
        while !AP_IDLE.load(Acquire) {
            Task::yield_now();
        }
    }
    // Do kernel MMIO before intentionally faulting and retiring user address spaces.
    space.activate();
    crate::devices::probe();
    run_user(0);
    user::isolation_probe();
    assert!(user::load(&user::PROBE[..50], 0).is_err(), "truncated ELF accepted");
    let mut damaged = user::PROBE.to_vec();
    damaged[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(user::load(&damaged, 0).is_err(), "ELF overflow accepted");
    let fault = user::load(user::FAULT_PROBE, 0).expect("fault probe ELF").run();
    assert!(matches!(fault, user::Stop::LoadPageFault(0xffff_ffff_8020_0000)), "{fault:?}");
    while Jiffies::elapsed().as_u64() <= start || TICKS[cpus - 1].load(Relaxed) == 0 {
        Task::yield_now();
    }
    assert_eq!(*CONTENTION.lock(), ROUNDS * cpus as u64);
    ostd::early_println!(
        "FINAL platform cpus={} own0={} own1={} shared={} wakes={} ticks0={} ticks1={} tlb=1 malformed=1 fault=1",
        cpus, COUNTS[0].load(Relaxed), COUNTS[1].load(Relaxed), *CONTENTION.lock(),
        WAKES.load(Relaxed), TICKS[0].load(Relaxed), TICKS[1].load(Relaxed)
    );
    if ostd::boot::boot_info().kernel_cmdline.split_ascii_whitespace().any(|argument| argument == "lab14.shell=1") {
        crate::progs::init();
        crate::fs::init();
        let shell = crate::process::Process::new(crate::progs::lookup_progs("init_proc").expect("init"));
        shell.run();
        shell.join();
    }
    crate::console::init();
    crate::course::probe();
    ostd::early_println!("FINAL poweroff");
    poweroff(ExitCode::Success);
}
