//! Stack overflow on Linux and macOS: one handler for `SIGSEGV` and
//! `SIGBUS`, installed once for the process, runs on an alternate signal
//! stack. A fault inside the guard region of the faulting thread's stack is
//! the overflow; any other fault goes to the action the signal had before.
//!
//! The handler reads only what it can read without a lock or an allocation:
//! the calling thread's guard region, in a thread-local [`Cell`] set before
//! the program runs, and the previous actions, stored once before the
//! handler is installed.

use std::cell::{Cell, OnceCell};
use std::ffi::{c_int, c_void};
use std::mem::MaybeUninit;
use std::ptr;
use std::sync::{Once, OnceLock};

use super::MESSAGE;
use crate::panic::PANIC_EXIT_CODE;

/// The least room the handler gets to run in (§13.10), when the system asks
/// for no more.
const HANDLER_STACK: usize = 64 * 1024;

/// The signals a fault in the guard page raises: `SIGSEGV` on Linux,
/// `SIGBUS` or `SIGSEGV` on macOS.
const SIGNALS: [c_int; 2] = [libc::SIGSEGV, libc::SIGBUS];

/// Installs the handler the first time.
static INSTALL: Once = Once::new();

/// The actions [`SIGNALS`] had before the handler was installed, in the same
/// order; set once, before the handler is.
static PREVIOUS: OnceLock<[libc::sigaction; 2]> = OnceLock::new();

std::thread_local! {
    /// The start and end of this thread's guard region, empty until the
    /// thread is prepared.
    static GUARD: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    /// Set once the thread is prepared: the alternate signal stack the
    /// runtime gave the thread, if the thread had none.
    static ALT_STACK: OnceCell<Option<AltStack>> = const { OnceCell::new() };
}

/// Sets up the calling thread, and the process the first time.
pub(crate) fn prepare_thread() {
    INSTALL.call_once(install);
    ALT_STACK.with(|slot| {
        slot.get_or_init(|| {
            GUARD.set(guard_of_this_thread());
            AltStack::give_if_missing()
        });
    });
}

/// Keeps the actions [`SIGNALS`] have, then installs the handler for them.
fn install() {
    let previous = SIGNALS.map(|signal| {
        let mut action = MaybeUninit::<libc::sigaction>::zeroed();
        // SAFETY: a null new action only reads the current one into
        // `action`, which is valid for writes.
        unsafe { libc::sigaction(signal, ptr::null(), action.as_mut_ptr()) };
        // SAFETY: zeroed is a valid `sigaction`, and the call filled it.
        unsafe { action.assume_init() }
    });
    // `install` runs once.
    let _ = PREVIOUS.set(previous);
    let handler: extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) = on_fault;
    // SAFETY: zeroed is a valid `sigaction`.
    let mut action: libc::sigaction = unsafe { MaybeUninit::zeroed().assume_init() };
    action.sa_sigaction = handler as libc::sighandler_t;
    action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
    for signal in SIGNALS {
        // SAFETY: `action` names a handler with the `SA_SIGINFO`
        // signature; its mask is empty from the zeroed start.
        unsafe { libc::sigaction(signal, &action, ptr::null_mut()) };
    }
}

/// The handler: reports a fault in the calling thread's guard region as a
/// stack overflow, and passes any other fault on.
extern "C" fn on_fault(signal: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    // SAFETY: the system passes the fault's `siginfo_t`, as `SA_SIGINFO`
    // asks.
    let address = unsafe { (*info).si_addr() } as usize;
    let (start, end) = GUARD.get();
    if (start..end).contains(&address) {
        report();
    }
    // SAFETY: the arguments are the ones the system passed.
    unsafe { pass_on(signal, info, context) };
}

/// Writes [`MESSAGE`] to stderr in one write and ends the process at once.
fn report() -> ! {
    // SAFETY: `MESSAGE` is readable for its length. Nothing is left to
    // report a failed write to.
    let _ = unsafe { libc::write(libc::STDERR_FILENO, MESSAGE.as_ptr().cast(), MESSAGE.len()) };
    // SAFETY: `_exit` has no preconditions.
    unsafe { libc::_exit(PANIC_EXIT_CODE) }
}

/// Hands a fault the runtime does not report to the action `signal` had
/// before: calls its handler, or, for the default action or none, restores
/// it and returns, so that the faulting instruction runs again and faults
/// under it.
///
/// # Safety
///
/// The arguments are the ones the system passed to [`on_fault`].
unsafe fn pass_on(signal: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    // The handler is installed for `SIGNALS` only, so the signal is found.
    let index = SIGNALS.iter().position(|s| *s == signal).unwrap_or(0);
    let Some(previous) = PREVIOUS.get().map(|actions| &actions[index]) else {
        // Not reached: the previous actions are kept before the handler is
        // installed. The default action is the safe one.
        // SAFETY: restoring the default action has no preconditions.
        unsafe { libc::signal(signal, libc::SIG_DFL) };
        return;
    };
    match previous.sa_sigaction {
        libc::SIG_DFL | libc::SIG_IGN => {
            // SAFETY: `previous` is an action the system handed back.
            unsafe { libc::sigaction(signal, previous, ptr::null_mut()) };
        }
        handler if previous.sa_flags & libc::SA_SIGINFO != 0 => {
            // SAFETY: with `SA_SIGINFO` the handler has this signature.
            let handler = unsafe {
                std::mem::transmute::<
                    libc::sighandler_t,
                    extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void),
                >(handler)
            };
            handler(signal, info, context);
        }
        handler => {
            // SAFETY: without `SA_SIGINFO` the handler takes the signal
            // alone.
            let handler =
                unsafe { std::mem::transmute::<libc::sighandler_t, extern "C" fn(c_int)>(handler) };
            handler(signal);
        }
    }
}

/// The guard region around `low`, the lowest address of a thread's stack:
/// `guard` bytes, at least a page, on each side. The system puts the guard
/// pages below `low`; some systems count them inside the stack they report
/// instead, so the region reaches as far above it.
fn guard_region(low: usize, guard: usize, page: usize) -> (usize, usize) {
    let guard = guard.max(page);
    (low.saturating_sub(guard), low.saturating_add(guard))
}

/// The guard region of the calling thread's stack, or an empty one when the
/// system does not say where the stack is.
#[cfg(target_os = "linux")]
fn guard_of_this_thread() -> (usize, usize) {
    let mut attr = MaybeUninit::<libc::pthread_attr_t>::zeroed();
    // SAFETY: `attr` is valid for writes; on success it is initialized and
    // destroyed below.
    if unsafe { libc::pthread_getattr_np(libc::pthread_self(), attr.as_mut_ptr()) } != 0 {
        return (0, 0);
    }
    let (mut low, mut size, mut guard) = (ptr::null_mut(), 0, 0);
    // SAFETY: `attr` was initialized by `pthread_getattr_np`; the outputs
    // are valid for writes.
    let found = unsafe { libc::pthread_attr_getstack(attr.as_ptr(), &mut low, &mut size) } == 0;
    // SAFETY: as above. A failure leaves `guard` at 0, a page below.
    unsafe { libc::pthread_attr_getguardsize(attr.as_ptr(), &mut guard) };
    // SAFETY: `attr` was initialized and is not used after.
    unsafe { libc::pthread_attr_destroy(attr.as_mut_ptr()) };
    if found {
        guard_region(low as usize, guard, page_size())
    } else {
        (0, 0)
    }
}

/// The guard region of the calling thread's stack.
#[cfg(target_os = "macos")]
fn guard_of_this_thread() -> (usize, usize) {
    // SAFETY: both take the calling thread, which is alive.
    let (top, size) = unsafe {
        let thread = libc::pthread_self();
        (
            libc::pthread_get_stackaddr_np(thread) as usize,
            libc::pthread_get_stacksize_np(thread),
        )
    };
    guard_region(top - size, 0, page_size())
}

/// The size of a memory page.
fn page_size() -> usize {
    // SAFETY: `sysconf` has no preconditions.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    // `-1` is a failure, which no supported system reports for the page
    // size; the smallest page of the supported targets stands in for it.
    usize::try_from(size).unwrap_or(4096)
}

/// The room the handler gets: [`HANDLER_STACK`], or `minimum` when larger,
/// rounded up to whole pages.
fn alt_stack_size(minimum: usize, page: usize) -> usize {
    HANDLER_STACK.max(minimum).next_multiple_of(page)
}

/// The smallest alternate signal stack the system takes.
fn minimum_signal_stack() -> usize {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `getauxval` has no preconditions; it returns 0 for an
        // entry the kernel did not pass.
        let reported = unsafe { libc::getauxval(libc::AT_MINSIGSTKSZ) };
        usize::try_from(reported)
            .unwrap_or(0)
            .max(libc::MINSIGSTKSZ)
    }
    #[cfg(not(target_os = "linux"))]
    {
        libc::MINSIGSTKSZ
    }
}

/// An alternate signal stack the runtime mapped for a thread, with a guard
/// page below it; dropped when the thread ends.
struct AltStack {
    /// The start of the mapping, the guard page.
    map: *mut c_void,
    /// The length of the mapping, guard page included.
    len: usize,
}

impl AltStack {
    /// Gives the calling thread an alternate signal stack when it has none,
    /// and returns it; `None` when the thread has one, or no memory is left
    /// to map one, in which case the handler runs on the faulting stack.
    fn give_if_missing() -> Option<AltStack> {
        let mut current = MaybeUninit::<libc::stack_t>::zeroed();
        // SAFETY: a null new stack only reads the current one into
        // `current`, which is valid for writes.
        if unsafe { libc::sigaltstack(ptr::null(), current.as_mut_ptr()) } != 0 {
            return None;
        }
        // SAFETY: the call filled `current`.
        let current = unsafe { current.assume_init() };
        if current.ss_flags & libc::SS_DISABLE == 0 {
            return None;
        }
        let page = page_size();
        let size = alt_stack_size(minimum_signal_stack(), page);
        let len = size + page;
        // SAFETY: a new private anonymous mapping touches no memory in use.
        let map = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if map == libc::MAP_FAILED {
            return None;
        }
        let stack = AltStack { map, len };
        // SAFETY: the first page of the mapping is the runtime's.
        if unsafe { libc::mprotect(map, page, libc::PROT_NONE) } != 0 {
            return None;
        }
        let new = libc::stack_t {
            // SAFETY: `page` is inside the mapping of `len` bytes.
            ss_sp: unsafe { map.cast::<u8>().add(page) }.cast(),
            ss_flags: 0,
            ss_size: size,
        };
        // SAFETY: `new` describes `size` writable bytes that live until
        // `stack` drops, which takes them back from the system first.
        if unsafe { libc::sigaltstack(&new, ptr::null_mut()) } != 0 {
            return None;
        }
        Some(stack)
    }
}

impl Drop for AltStack {
    fn drop(&mut self) {
        let off = libc::stack_t {
            ss_sp: ptr::null_mut(),
            ss_flags: libc::SS_DISABLE,
            ss_size: 0,
        };
        // SAFETY: disabling the alternate stack has no preconditions; the
        // thread is ending, so no handler of its runs on the stack again.
        unsafe { libc::sigaltstack(&off, ptr::null_mut()) };
        // SAFETY: `map` and `len` are the mapping `give_if_missing` made,
        // and nothing uses it any more.
        unsafe { libc::munmap(self.map, self.len) };
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;

    use super::*;
    use crate::entry::run_entry;
    use crate::test_util::{child, only_in_child};

    /// What the handler installed before the runtime's writes to stderr.
    const PREVIOUS_LINE: &[u8] = b"previous handler\n";

    /// The code the handler installed before the runtime's exits with.
    const PREVIOUS_CODE: i32 = 42;

    /// A handler installed before the runtime's, with the `SA_SIGINFO`
    /// signature.
    extern "C" fn previous_with_info(signal: c_int, _: *mut libc::siginfo_t, _: *mut c_void) {
        previous(signal);
    }

    /// A handler installed before the runtime's.
    extern "C" fn previous(_: c_int) {
        // SAFETY: the line is readable for its length; `_exit` has no
        // preconditions.
        unsafe {
            libc::write(
                libc::STDERR_FILENO,
                PREVIOUS_LINE.as_ptr().cast(),
                PREVIOUS_LINE.len(),
            );
            libc::_exit(PREVIOUS_CODE);
        }
    }

    /// Sets the action of [`SIGNALS`] to `handler` with `flags`, before the
    /// runtime installs its own.
    fn set_previous(handler: libc::sighandler_t, flags: c_int) {
        // SAFETY: zeroed is a valid `sigaction`.
        let mut action: libc::sigaction = unsafe { MaybeUninit::zeroed().assume_init() };
        action.sa_sigaction = handler;
        action.sa_flags = flags;
        for signal in SIGNALS {
            // SAFETY: `handler` has the signature `flags` says.
            unsafe { libc::sigaction(signal, &action, ptr::null_mut()) };
        }
    }

    /// Reads a page no one may read, far from any stack.
    fn fault() {
        let page = page_size();
        // SAFETY: a new private anonymous mapping touches no memory in use.
        let map = unsafe {
            libc::mmap(
                ptr::null_mut(),
                page,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        assert_ne!(map, libc::MAP_FAILED);
        // SAFETY: the address is mapped; reading it faults, which is the
        // point.
        let _ = unsafe { ptr::read_volatile(map.cast::<u8>()) };
    }

    /// Runs a program that faults outside the guard region, after setting
    /// the action the runtime finds to `handler` with `flags`.
    fn fault_after(handler: libc::sighandler_t, flags: c_int) {
        only_in_child(|| {
            set_previous(handler, flags);
            run_entry(Box::new([]), || {
                fault();
                0
            });
        });
    }

    #[test]
    fn a_fault_outside_the_guard_region_goes_to_the_previous_handler() {
        for test in [
            "child_faults_after_a_handler",
            "child_faults_after_a_handler_with_info",
        ] {
            let out = child(&format!("stack_overflow::unix::tests::{test}"));
            assert_eq!(
                out.status.code(),
                Some(PREVIOUS_CODE),
                "{test}: {}",
                out.status
            );
            assert_eq!(out.stderr, PREVIOUS_LINE, "{test}");
        }
    }

    #[test]
    fn a_fault_outside_the_guard_region_gets_the_default_action_it_had() {
        let out = child("stack_overflow::unix::tests::child_faults_by_default");
        let signal = out.status.signal();
        assert!(
            signal == Some(libc::SIGSEGV) || signal == Some(libc::SIGBUS),
            "{}",
            out.status
        );
        assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_faults_after_a_handler() {
        let handler: extern "C" fn(c_int) = previous;
        fault_after(handler as libc::sighandler_t, 0);
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_faults_after_a_handler_with_info() {
        let handler: extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) = previous_with_info;
        fault_after(handler as libc::sighandler_t, libc::SA_SIGINFO);
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_faults_by_default() {
        fault_after(libc::SIG_DFL, 0);
    }

    #[test]
    fn the_guard_region_spans_the_guard_on_both_sides_of_the_stack_start() {
        assert_eq!(guard_region(0x10_000, 0, 0x1000), (0xF_000, 0x11_000));
        assert_eq!(guard_region(0x10_000, 0x2000, 0x1000), (0xE_000, 0x12_000));
        assert_eq!(guard_region(0x800, 0, 0x1000), (0, 0x1800));
        assert_eq!(
            guard_region(usize::MAX - 0x800, 0, 0x1000),
            (usize::MAX - 0x1800, usize::MAX)
        );
    }

    #[test]
    fn the_alternate_stack_is_64_kib_or_the_system_minimum_in_whole_pages() {
        assert_eq!(alt_stack_size(2048, 0x1000), 64 * 1024);
        assert_eq!(alt_stack_size(70_000, 0x1000), 73_728);
        assert_eq!(alt_stack_size(64 * 1024 + 1, 0x4000), 80 * 1024);
    }

    #[test]
    fn a_thread_gets_a_guard_region_below_its_own_stack() {
        prepare_thread();
        let local = 0u8;
        let here = ptr::from_ref(&local) as usize;
        let (start, end) = GUARD.get();
        assert!(start < end, "{start:#x}..{end:#x}");
        assert!(end <= here, "{start:#x}..{end:#x} above {here:#x}");
    }
}
