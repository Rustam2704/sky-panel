//! The signals that end a program, as events of its loop.
//!
//! Taken with a handler, not with a blocked mask and a signalfd (calloop's `Signals`). A mask belongs to each thread, so it had to be
//! set before any thread existed, and a program started by the process keeps it: until 24.12.2026 nothing the panel started could be
//! ended by SIGTERM (`timeout 1 sleep 6` in a command item was ended by its SIGKILL only). A handler belongs to the whole process, and
//! `execve` puts a handled signal back to its default action.
use std::io::{self, PipeReader, Read};
use std::os::fd::IntoRawFd;
use std::sync::atomic::{AtomicI32, Ordering};

use calloop::generic::Generic;
use calloop::{Interest, LoopHandle, Mode, PostAction};

/// The write end of the pipe the handler tells. Never closed: a handler may be running in any thread.
static TOLD: AtomicI32 = AtomicI32::new(-1);

/// Signals this process has taken. Dropped, they end the process again as if nobody had taken them.
#[derive(Debug)]
struct Taken(Vec<i32>);

impl Drop for Taken {
    fn drop(&mut self) {
        for &signal in &self.0 {
            let _ = act(signal, libc::SIG_DFL);
        }
    }
}

/// The ending signals of the process, waiting for its loop.
#[derive(Debug)]
pub struct Ending {
    pipe: PipeReader,
    taken: Taken,
}

impl Ending {
    /// From here on a signal of `signals` waits for the loop instead of ending the process at once: the first thing a program does that
    /// has something to put back at its end.
    pub fn take(signals: &[i32]) -> io::Result<Ending> {
        let (pipe, told) = io::pipe()?;
        // a handler must never wait, not even for a full pipe
        rustix::fs::fcntl_setfl(&told, rustix::fs::OFlags::NONBLOCK)?;
        TOLD.store(told.into_raw_fd(), Ordering::SeqCst);
        let mut taken = Taken(Vec::new());
        for &signal in signals {
            act(signal, tell as *const () as libc::sighandler_t)?;
            taken.0.push(signal);
        }
        unblock(signals);
        Ok(Ending { pipe, taken })
    }

    /// `ended(signal, data)` for each signal, those that came before this call included.
    pub fn insert<'l, D>(self, handle: &LoopHandle<'l, D>, mut ended: impl FnMut(i32, &mut D) + 'l) -> Result<(), String> {
        let Ending { pipe, taken } = self;
        let source = Generic::new(pipe, Interest::READ, Mode::Level);
        let inserted = handle.insert_source(source, move |_, pipe, data| {
            // the signals stay taken as long as the loop reads them
            let _ = &taken;
            let mut signals = [0u8; 16];
            let mut reader: &PipeReader = pipe;
            let count = reader.read(&mut signals)?;
            for &signal in &signals[..count] {
                ended(i32::from(signal), data);
            }
            Ok(PostAction::Continue)
        });
        inserted.map(|_| ()).map_err(|e| e.to_string())
    }
}

/// The handler: one byte, the signal's number, for the loop.
extern "C" fn tell(signal: libc::c_int) {
    let byte = signal.to_le_bytes()[0];
    // SAFETY: `write` and the thread's `errno` may be used in a handler; the interrupted code finds its `errno` as it was.
    unsafe {
        let errno = libc::__errno_location();
        let kept = *errno;
        libc::write(TOLD.load(Ordering::SeqCst), std::ptr::from_ref(&byte).cast(), 1);
        *errno = kept;
    }
}

fn act(signal: i32, handler: libc::sighandler_t) -> io::Result<()> {
    // SAFETY: `action` is a whole `sigaction` (zeroed, its mask emptied); `handler` is `SIG_DFL` or `tell`.
    let done = unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handler;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&raw mut action.sa_mask);
        libc::sigaction(signal, &raw const action, std::ptr::null_mut())
    };
    if done == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// `signal` ends this process, whatever the program that started it had made of it: a blocked and an ignored signal are inherited.
pub(crate) fn ends_by(signal: i32) -> io::Result<()> {
    act(signal, libc::SIG_DFL)?;
    unblock(&[signal]);
    Ok(())
}

/// Whoever started this program may have had the signals blocked, and a mask is inherited: a blocked one would never reach the handler.
fn unblock(signals: &[i32]) {
    // SAFETY: `set` is initialised by `sigemptyset` before it is read; the calls touch only it and this thread's mask.
    unsafe {
        let mut set = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        libc::sigemptyset(set.as_mut_ptr());
        for &signal in signals {
            libc::sigaddset(set.as_mut_ptr(), signal);
        }
        libc::pthread_sigmask(libc::SIG_UNBLOCK, set.as_ptr(), std::ptr::null_mut());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::Duration;

    fn blocked(status: &str) -> u64 {
        let mask = status.lines().find_map(|l| l.strip_prefix("SigBlk:")).expect("a SigBlk line");
        u64::from_str_radix(mask.trim(), 16).expect("a mask")
    }

    /// One test for the module: the handler and its pipe are the whole process's.
    #[test]
    fn a_signal_is_an_event_of_the_loop_and_is_not_blocked_in_a_child() {
        let signal = libc::SIGUSR2;
        // started by a program that had the signal blocked
        // SAFETY: only this thread's mask is changed, with a set initialised by `sigemptyset`.
        unsafe {
            let mut set = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
            libc::sigemptyset(set.as_mut_ptr());
            libc::sigaddset(set.as_mut_ptr(), signal);
            libc::pthread_sigmask(libc::SIG_BLOCK, set.as_ptr(), std::ptr::null_mut());
        }
        let ending = Ending::take(&[signal]).expect("taken");
        // it comes before the loop is there: it waits
        // SAFETY: the handler of this signal was installed above.
        unsafe { libc::raise(signal) };
        let mut event_loop: calloop::EventLoop<Vec<i32>> = calloop::EventLoop::try_new().expect("a loop");
        ending.insert(&event_loop.handle(), |signal, seen: &mut Vec<i32>| seen.push(signal)).expect("a source");
        let mut seen = Vec::new();
        event_loop.dispatch(Some(Duration::from_secs(20)), &mut seen).expect("dispatch");
        assert_eq!(seen, [signal]);
        // SAFETY: as above.
        unsafe { libc::raise(signal) };
        event_loop.dispatch(Some(Duration::from_secs(20)), &mut seen).expect("dispatch");
        assert_eq!(seen, [signal, signal], "each one is told");

        let child = Command::new("cat").arg("/proc/self/status").output().expect("cat");
        assert_eq!(blocked(&String::from_utf8_lossy(&child.stdout)) & (1 << (signal - 1)), 0, "a child can be ended by it");

        drop(event_loop);
        // SAFETY: a null new action only reads the present one into `old`, a whole `sigaction`.
        let now = unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, std::ptr::null(), &raw mut old);
            old.sa_sigaction
        };
        assert_eq!(now, libc::SIG_DFL, "the loop is gone: the signal ends the process again");
    }
}
