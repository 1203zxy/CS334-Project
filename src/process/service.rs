//! The network service control channel is the host's serial EOT byte.
//! Only interrupt a waiting thread with a registered SIGTERM handler.
use super::{Process, UserContext, current_thread, elf::SIGRETURN};
use crate::{
    error::{Errno, Error, Result},
    syscall::{SyscallReturn, vfs},
};
use ostd::{sync::Mutex, user::UserContextApi};

const SIGTERM: usize = 15;

#[derive(Default)]
struct State {
    enabled: bool,
    // RV64 kernel sigaction: handler, flags, mask.
    action: [u8; 24],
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
        Self(Mutex::new(State {
            action: self.0.lock().action,
            ..State::default()
        }))
    }

    pub fn reset(&self) {
        self.0.lock().action = [0; 24];
    }

    pub fn sigaction(&self, p: &Process, args: [usize; 6]) -> Result<SyscallReturn> {
        let [_, new, old, size, ..] = args;
        if size != 8 {
            return Err(Error::new(Errno::EINVAL));
        }
        let mut action = [0; 24];
        if new != 0 {
            vfs::copy_from_user(p, new, &mut action)?;
        }
        let mut state = self.0.lock();
        if old != 0 {
            vfs::copy_to_user(p, old, &state.action)?;
        }
        if new != 0 {
            state.action = action;
        }
        Ok(SyscallReturn(0))
    }

    pub fn interrupt(&self) -> bool {
        let mut state = self.0.lock();
        if !state.enabled
            || state.delivered
            || usize::from_ne_bytes(state.action[..8].try_into().unwrap()) <= 1
        {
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
            usize::from_ne_bytes(state.action[..8].try_into().unwrap()),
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
    ) -> Result<()> {
        let mut info = [0; 128];
        info[..4].copy_from_slice(&(SIGTERM as i32).to_ne_bytes());
        let sp = ctx
            .sp()
            .checked_sub(info.len())
            .ok_or(Error::new(Errno::EFAULT))?
            & !15;
        vfs::copy_to_user(p, sp, &info)?;
        ctx.set_sp(sp);
        ctx.set_a0(SIGTERM);
        ctx.set_a1(sp);
        ctx.set_a2(0);
        ctx.set_ra(SIGRETURN);
        ctx.set_instruction_pointer(handler);
        self.0.lock().delivered = true;
        ostd::early_println!("TRIAL service SIGTERM delivered tid={}", tid);
        Ok(())
    }

    pub fn delivered(&self) -> bool {
        self.0.lock().delivered
    }
}
