//! The network service control channel is the host's serial EOT byte.
//! Child exits also wake event waits for runtimes that subscribe to SIGCHLD.
use super::{Process, UserContext, current_thread, elf::SIGRETURN};
use crate::{
    error::{Errno, Error, Result},
    syscall::{SyscallReturn, vfs},
};
use ostd::{sync::Mutex, user::UserContextApi};

const SIGTERM: usize = 15;
const SIGCHLD: usize = 17;

#[derive(Clone, Copy)]
pub(super) struct ChildExit {
    pub pid: usize,
    pub uid: u32,
    pub status: u32,
}

fn handler(action: &[u8; 24]) -> usize {
    usize::from_ne_bytes(action[..8].try_into().unwrap())
}

#[derive(Default)]
struct State {
    enabled: bool,
    // RV64 kernel sigaction: handler, flags, mask.
    action: [u8; 24],
    child_action: [u8; 24],
    child: Option<ChildExit>,
    delivered: bool,
}

pub(crate) struct Service(Mutex<State>);

impl Service {
    pub fn new() -> Self {
        Self(Mutex::new(State::default()))
    }
    pub fn enable(&self) {
        self.0.lock().enabled = true;
    }

    pub fn fork(&self) -> Self {
        let state = self.0.lock();
        Self(Mutex::new(State {
            action: state.action,
            child_action: state.child_action,
            ..State::default()
        }))
    }

    pub fn reset(&self) {
        let mut state = self.0.lock();
        state.action = [0; 24];
        state.child_action = [0; 24];
        state.child = None;
    }

    pub fn sigaction(&self, p: &Process, args: [usize; 6]) -> Result<SyscallReturn> {
        let [signal, new, old, size, ..] = args;
        if size != 8 {
            return Err(Error::new(Errno::EINVAL));
        }
        let mut action = [0; 24];
        if new != 0 {
            vfs::copy_from_user(p, new, &mut action)?;
        }
        let mut state = self.0.lock();
        let slot = if signal == SIGCHLD {
            &mut state.child_action
        } else {
            &mut state.action
        };
        if old != 0 {
            vfs::copy_to_user(p, old, slot)?;
        }
        if new != 0 {
            *slot = action;
            if signal == SIGCHLD && handler(&action) <= 1 {
                state.child = None;
            }
        }
        Ok(SyscallReturn(0))
    }

    pub(super) fn child_exit(&self, exit: ChildExit) {
        let mut state = self.0.lock();
        if handler(&state.child_action) > 1 {
            // Standard signals coalesce. wait4 still retains each child's status.
            state.child.get_or_insert(exit);
            drop(state);
            crate::fs::events::notify();
        }
    }

    pub(super) fn take_child(&self) -> Option<(usize, ChildExit)> {
        let mut state = self.0.lock();
        Some((handler(&state.child_action), state.child.take()?))
    }

    pub fn interrupt(&self) -> bool {
        let mut state = self.0.lock();
        if state.child.is_some() {
            return true;
        }
        if !state.enabled || state.delivered || handler(&state.action) <= 1 {
            return false;
        }
        // OpenSBI 1.3 predates the debug console extension.
        #[allow(deprecated)]
        let byte = sbi_rt::legacy::console_getchar();
        if byte != 4 {
            return false;
        }
        // Snapshot the disposition for the thread that will return EINTR.
        state.enabled = false;
        current_thread().term_handler.store(
            handler(&state.action),
            core::sync::atomic::Ordering::Relaxed,
        );
        true
    }

    pub fn deliver(
        &self,
        p: &Process,
        ctx: &mut UserContext,
        tid: usize,
        handler: usize,
        child: Option<ChildExit>,
    ) -> Result<()> {
        let mut info = [0; 128];
        let signal = if let Some(exit) = child {
            let signaled = exit.status & 127 != 0;
            let code = if signaled { 2i32 } else { 1i32 };
            let status = if signaled {
                exit.status & 127
            } else {
                exit.status >> 8
            };
            info[8..12].copy_from_slice(&code.to_ne_bytes());
            info[16..20].copy_from_slice(&(exit.pid as i32).to_ne_bytes());
            info[20..24].copy_from_slice(&exit.uid.to_ne_bytes());
            info[24..28].copy_from_slice(&status.to_ne_bytes());
            SIGCHLD
        } else {
            SIGTERM
        };
        info[..4].copy_from_slice(&(signal as i32).to_ne_bytes());
        let sp = ctx
            .sp()
            .checked_sub(info.len())
            .ok_or(Error::new(Errno::EFAULT))?
            & !15;
        vfs::copy_to_user(p, sp, &info)?;
        ctx.set_sp(sp);
        ctx.set_a0(signal);
        ctx.set_a1(sp);
        ctx.set_a2(0);
        ctx.set_ra(SIGRETURN);
        ctx.set_instruction_pointer(handler);
        if signal == SIGTERM {
            self.0.lock().delivered = true;
            ostd::early_println!("TRIAL service SIGTERM delivered tid={}", tid);
        }
        Ok(())
    }

    pub fn delivered(&self) -> bool {
        self.0.lock().delivered
    }
}
