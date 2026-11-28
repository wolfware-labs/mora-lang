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

use mora_rt_core::panic::panicking;

use super::MESSAGE;
use crate::coverage::write_coverage_counts;
use crate::panic::PANIC_EXIT_CODE;

/// The least room the handler gets to run in (§13.10), when the system asks
/// for no more.
const HANDLER_STACK: usize = 64 * 1024;

/// The signals a fault in the guard page raises: `SIGSEGV` on Linux,
/// `SIGBUS` or `SIGSEGV` on macOS.
const SIGNALS: [c_int; 2] = [libc::SIGSEGV, libc::SIGBUS];

/// The system's default action, with no flags.
// SAFETY: zeroed is a valid `sigaction`, and `SIG_DFL` is 0.
const DEFAULT_ACTION: libc::sigaction = unsafe { MaybeUninit::zeroed().assume_init() };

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

/// Writes [`MESSAGE`] to stderr in one write and ends the process at once;
/// an overflow while a panic is printed writes nothing more (§11.4).
fn report() -> ! {
    if !panicking() {
        // SAFETY: `MESSAGE` is readable for its length. Nothing is left to
        // report a failed write to.
        let _ = unsafe { libc::write(libc::STDERR_FILENO, MESSAGE.as_ptr().cast(), MESSAGE.len()) };
    }
    write_coverage_counts!();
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
    // The previous actions are kept before the handler is installed, so
    // they are there; the default action is the safe one if not.
    let previous = PREVIOUS
        .get()
        .map_or(&DEFAULT_ACTION, |actions| &actions[index]);
    match previous.sa_sigaction {
        libc::SIG_DFL | libc::SIG_IGN => {
            // The fault comes again under that action, which ends the
            // process.
            write_coverage_counts!();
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
pub fn guard_of_this_thread() -> (usize, usize) {
    stack_of_this_thread().map_or((0, 0), |(low, guard)| guard_region(low, guard, page_size()))
}

/// The lowest address of the calling thread's stack and the size of the
/// guard the system put below it, or `None` when the system does not say.
#[cfg(target_os = "linux")]
fn stack_of_this_thread() -> Option<(usize, usize)> {
    // SAFETY: neither call has preconditions.
    let main = unsafe { libc::gettid() == libc::getpid() };
    if main {
        main_thread_stack()
    } else {
        other_thread_stack()
    }
}

/// The main thread's stack: it grows on demand up to its size limit
/// (`RLIMIT_STACK`) below the end of its mapping, the `[stack]` line of
/// `/proc/self/maps`, which is where the system stops it. Some C libraries
/// report only the part already in use as the main thread's stack, so the
/// limit is read here instead. `None` when there is no limit, or the
/// mapping cannot be read, see [`main_stack_low`].
#[cfg(target_os = "linux")]
fn main_thread_stack() -> Option<(usize, usize)> {
    let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
    let end = stack_end(&maps)?;
    let mut limit = libc::rlimit {
        rlim_cur: libc::RLIM_INFINITY,
        rlim_max: libc::RLIM_INFINITY,
    };
    // SAFETY: `limit` is valid for writes. A failure leaves no limit.
    unsafe { libc::getrlimit(libc::RLIMIT_STACK, &mut limit) };
    Some((main_stack_low(end, limit.rlim_cur)?, 0))
}

/// The lowest address of the main thread's stack: `limit` bytes, its size
/// limit, below `end`, the end of its mapping. With no limit the stack
/// grows until it meets other memory, at an address no one can say in
/// advance, so there is no guard region, and an overflow ends the process
/// by the signal's previous action (§13.10).
#[cfg(target_os = "linux")]
fn main_stack_low(end: usize, limit: libc::rlim_t) -> Option<usize> {
    if limit == libc::RLIM_INFINITY {
        return None;
    }
    Some(end.saturating_sub(usize::try_from(limit).unwrap_or(usize::MAX)))
}

/// The end of the main thread's stack mapping in `maps`, the text of
/// `/proc/self/maps`.
#[cfg(target_os = "linux")]
fn stack_end(maps: &str) -> Option<usize> {
    mappings(maps)
        .find(|mapping| mapping.name == "[stack]")
        .map(|mapping| mapping.end)
}

/// A line of `/proc/self/maps`.
#[cfg(target_os = "linux")]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the tests read where a mapping starts and its protection"
    )
)]
struct Mapping<'a> {
    /// The first address.
    start: usize,
    /// The address after the last.
    end: usize,
    /// Read, write, execute and private or shared, as `rw-p`.
    permissions: &'a str,
    /// The file up to its first space, or a name such as `[stack]`; empty for none.
    name: &'a str,
}

/// The mappings `maps`, the text of `/proc/self/maps`, lists, in its order;
/// a line that is not one is left out.
#[cfg(target_os = "linux")]
fn mappings(maps: &str) -> impl Iterator<Item = Mapping<'_>> {
    maps.lines().filter_map(|line| {
        let mut fields = line.split_ascii_whitespace();
        let (start, end) = fields.next()?.split_once('-')?;
        let permissions = fields.next()?;
        // The offset, the device and the inode come before the name.
        let name = fields.nth(3).unwrap_or("");
        Some(Mapping {
            start: usize::from_str_radix(start, 16).ok()?,
            end: usize::from_str_radix(end, 16).ok()?,
            permissions,
            name,
        })
    })
}

/// A thread other than the main one: the system made its stack whole, and
/// says where it is.
#[cfg(target_os = "linux")]
fn other_thread_stack() -> Option<(usize, usize)> {
    let mut attr = MaybeUninit::<libc::pthread_attr_t>::zeroed();
    // SAFETY: `attr` is valid for writes; on success it is initialized and
    // destroyed below.
    succeeded(unsafe { libc::pthread_getattr_np(libc::pthread_self(), attr.as_mut_ptr()) })?;
    let (mut low, mut size, mut guard) = (ptr::null_mut(), 0, 0);
    // SAFETY: `attr` was initialized by `pthread_getattr_np`; the outputs
    // are valid for writes.
    let found =
        succeeded(unsafe { libc::pthread_attr_getstack(attr.as_ptr(), &mut low, &mut size) });
    // SAFETY: as above. A failure leaves `guard` at 0, a page below.
    unsafe { libc::pthread_attr_getguardsize(attr.as_ptr(), &mut guard) };
    // SAFETY: `attr` was initialized and is not used after.
    unsafe { libc::pthread_attr_destroy(attr.as_mut_ptr()) };
    found.map(|()| (low as usize, guard))
}

/// The lowest address of the calling thread's stack.
#[cfg(target_os = "macos")]
fn stack_of_this_thread() -> Option<(usize, usize)> {
    // SAFETY: both take the calling thread, which is alive.
    let (top, size) = unsafe {
        let thread = libc::pthread_self();
        (
            libc::pthread_get_stackaddr_np(thread) as usize,
            libc::pthread_get_stacksize_np(thread),
        )
    };
    Some((top - size, 0))
}

/// `Some` when `code`, what a call to the system returned, says it
/// succeeded.
fn succeeded(code: c_int) -> Option<()> {
    if code == 0 { Some(()) } else { None }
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
        succeeded(unsafe { libc::sigaltstack(ptr::null(), current.as_mut_ptr()) })?;
        // SAFETY: the call filled `current`.
        if unsafe { current.assume_init() }.ss_flags & libc::SS_DISABLE == 0 {
            return None;
        }
        let stack = AltStack::map(alt_stack_size(minimum_signal_stack(), page_size()))?;
        // SAFETY: the stack's bytes are writable and live until `stack`
        // drops, which takes them back from the system first.
        succeeded(unsafe { libc::sigaltstack(&stack.signal_stack(), ptr::null_mut()) })?;
        Some(stack)
    }

    /// Maps `size` bytes for a stack, with a guard page below them; `None`
    /// when no memory is left to map them.
    fn map(size: usize) -> Option<AltStack> {
        let page = page_size();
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
        succeeded(unsafe { libc::mprotect(map, page, libc::PROT_NONE) })?;
        Some(stack)
    }

    /// The stack as `sigaltstack` takes it: the mapping above its guard
    /// page.
    fn signal_stack(&self) -> libc::stack_t {
        let page = page_size();
        libc::stack_t {
            // SAFETY: `page` is inside the mapping of `len` bytes.
            ss_sp: unsafe { self.map.cast::<u8>().add(page) }.cast(),
            ss_flags: 0,
            ss_size: self.len - page,
        }
    }
}

impl Drop for AltStack {
    fn drop(&mut self) {
        let mut current = MaybeUninit::<libc::stack_t>::zeroed();
        // SAFETY: a null new stack only reads the current one. A failure
        // leaves a null stack, which is not this one.
        unsafe { libc::sigaltstack(ptr::null(), current.as_mut_ptr()) };
        // SAFETY: zeroed is a valid `stack_t`, and the call filled it.
        if unsafe { current.assume_init() }.ss_sp == self.signal_stack().ss_sp {
            let off = libc::stack_t {
                ss_sp: ptr::null_mut(),
                ss_flags: libc::SS_DISABLE,
                ss_size: 0,
            };
            // SAFETY: disabling the alternate stack has no preconditions;
            // the thread is ending, so no handler of its runs on the stack
            // again.
            unsafe { libc::sigaltstack(&off, ptr::null_mut()) };
        }
        // SAFETY: `map` and `len` are the mapping `map` made, and nothing
        // uses it any more.
        unsafe { libc::munmap(self.map, self.len) };
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;

    use mora_rt_core::panic::panic_without_location;

    use super::*;
    use crate::entry::run_entry;
    use crate::test_util::{child, child_with_backtraces, only_in_child};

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
        // SAFETY: the line is readable for its length.
        unsafe {
            libc::write(
                libc::STDERR_FILENO,
                PREVIOUS_LINE.as_ptr().cast(),
                PREVIOUS_LINE.len(),
            )
        };
        write_coverage_counts!();
        // SAFETY: `_exit` has no preconditions.
        unsafe { libc::_exit(PREVIOUS_CODE) }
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

    /// The panic the overflow test raises, whose backtrace overflows.
    const FIRST: &str = "panic: first\n";

    #[test]
    fn an_overflow_while_a_panic_prints_writes_nothing_more() {
        let out = child_with_backtraces(
            "stack_overflow::unix::tests::child_overflows_printing_a_backtrace",
        );
        assert_eq!(out.status.code(), Some(PANIC_EXIT_CODE), "{}", out.status);
        // The backtrace is written in one write once formatted, so the
        // overflow while it is formatted leaves only the panic's text.
        assert_eq!(String::from_utf8_lossy(&out.stderr), FIRST);
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_overflows_printing_a_backtrace() {
        only_in_child(|| {
            // Too little stack to symbolize a backtrace.
            let thread = std::thread::Builder::new()
                .stack_size(48 * 1024)
                .spawn(|| {
                    run_entry(Box::new([]), || {
                        panic_without_location(format_args!("first"))
                    })
                })
                .unwrap();
            let _ = thread.join();
        });
    }

    /// A `/proc/self/maps` with the main thread's stack, a line that is not
    /// a mapping and a mapping with no name.
    #[cfg(target_os = "linux")]
    const MAPS: &str = "\
55d0c0a00000-55d0c0a21000 r--p 00000000 08:02 1234      /usr/bin/program
7ffc8e1f0000-7ffc8e212000 rw-p 00000000 00:00 0         [stack]
not a mapping
7ffc8e3fe000-7ffc8e400000 r-xp 00000000 00:00 0
";

    #[cfg(target_os = "linux")]
    #[test]
    fn the_main_stack_ends_where_its_mapping_does() {
        assert_eq!(stack_end(MAPS), Some(0x7ffc_8e21_2000));
        assert_eq!(stack_end(""), None);
        assert_eq!(stack_end("7ffc8e1f0000-7ffc8e212000 rw-p 0 00:00 0"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn each_mapping_has_its_range_permissions_and_name() {
        let found: Vec<_> = mappings(MAPS)
            .map(|m| (m.start, m.end, m.permissions, m.name))
            .collect();
        assert_eq!(
            found,
            [
                (
                    0x55d0_c0a0_0000,
                    0x55d0_c0a2_1000,
                    "r--p",
                    "/usr/bin/program"
                ),
                (0x7ffc_8e1f_0000, 0x7ffc_8e21_2000, "rw-p", "[stack]"),
                (0x7ffc_8e3f_e000, 0x7ffc_8e40_0000, "r-xp", ""),
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_main_stack_reaches_down_as_far_as_its_size_limit() {
        let end = 0x7ffc_8e21_2000;
        assert_eq!(main_stack_low(end, 8 << 20), Some(end - (8 << 20)));
        assert_eq!(main_stack_low(0x1000, 0x2000), Some(0));
        // No limit: no one can say where the stack stops.
        assert_eq!(main_stack_low(end, libc::RLIM_INFINITY), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_main_stack_reaches_its_size_limit_below_where_it_is_now() {
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        let now = mappings(&maps).find(|m| m.name == "[stack]").unwrap();
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `limit` is valid for writes.
        let code = unsafe { libc::getrlimit(libc::RLIMIT_STACK, &mut limit) };
        assert_eq!(code, 0);
        // No limit, no region.
        let expected = (limit.rlim_cur != libc::RLIM_INFINITY)
            .then(|| (now.end - usize::try_from(limit.rlim_cur).unwrap(), 0));
        assert_eq!(main_thread_stack(), expected);
        assert!(
            expected.is_none_or(|(low, _)| low < now.start),
            "{expected:x?}"
        );
    }

    /// The calling thread's alternate signal stack, as `sigaltstack`
    /// reports it.
    fn current_signal_stack() -> libc::stack_t {
        let mut current = MaybeUninit::<libc::stack_t>::zeroed();
        // SAFETY: a null new stack only reads the current one.
        let code = unsafe { libc::sigaltstack(ptr::null(), current.as_mut_ptr()) };
        assert_eq!(code, 0);
        // SAFETY: the call filled it.
        unsafe { current.assume_init() }
    }

    /// Makes `stack` the calling thread's alternate signal stack.
    fn set_signal_stack(stack: &libc::stack_t) {
        // SAFETY: `stack` is one `sigaltstack` reported, or disables it.
        assert_eq!(unsafe { libc::sigaltstack(stack, ptr::null_mut()) }, 0);
    }

    /// Takes the calling thread's alternate signal stack away, and returns
    /// it, to be set again.
    fn disable_signal_stack() -> libc::stack_t {
        let had = current_signal_stack();
        set_signal_stack(&libc::stack_t {
            ss_sp: ptr::null_mut(),
            ss_flags: libc::SS_DISABLE,
            ss_size: 0,
        });
        had
    }

    /// Whether the page at `address` is mapped.
    fn is_mapped(address: *mut c_void) -> bool {
        let mut resident = [0; 1];
        // SAFETY: `resident` holds the one page asked about.
        unsafe { libc::mincore(address, page_size(), resident.as_mut_ptr().cast()) == 0 }
    }

    #[test]
    fn a_thread_that_has_an_alternate_stack_keeps_it() {
        std::thread::spawn(|| {
            let before = current_signal_stack();
            assert_eq!(before.ss_flags & libc::SS_DISABLE, 0, "no stack to keep");
            prepare_thread();
            assert_eq!(current_signal_stack().ss_sp, before.ss_sp);
            assert_eq!(
                ALT_STACK.with(|slot| slot.get().map(Option::is_none)),
                Some(true)
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn dropping_an_alternate_stack_unmaps_it_and_takes_it_back_only_from_its_thread() {
        // In a child process, where no other test maps the pages again
        // before they are checked.
        let out = child("stack_overflow::unix::tests::child_drops_alternate_stacks");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{stderr}");
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_drops_alternate_stacks() {
        only_in_child(|| {
            std::thread::spawn(|| {
                let had = disable_signal_stack();
                let stack = AltStack::give_if_missing().unwrap();
                let given = current_signal_stack();
                assert_eq!(given.ss_flags, 0);
                assert_eq!(given.ss_sp, stack.signal_stack().ss_sp);
                drop(stack);
                assert_ne!(current_signal_stack().ss_flags & libc::SS_DISABLE, 0);
                assert!(!is_mapped(given.ss_sp));
                set_signal_stack(&had);

                // A stack the thread does not use leaves the one it does.
                let stack = AltStack::map(HANDLER_STACK).unwrap();
                let unused = stack.signal_stack().ss_sp;
                drop(stack);
                assert_eq!(current_signal_stack().ss_sp, had.ss_sp);
                assert_eq!(current_signal_stack().ss_flags, had.ss_flags);
                assert!(!is_mapped(unused));
            })
            .join()
            .unwrap();
        });
    }

    #[test]
    fn an_alternate_stack_is_its_size_above_one_guard_page() {
        let stack = AltStack::map(HANDLER_STACK).unwrap();
        assert_eq!(stack.len, HANDLER_STACK + page_size());
        let signal = stack.signal_stack();
        assert_eq!(signal.ss_size, HANDLER_STACK);
        assert_eq!(signal.ss_sp as usize, stack.map as usize + page_size());
        assert_eq!(signal.ss_flags, 0);
    }

    #[test]
    fn no_alternate_stack_is_mapped_when_no_memory_is_left() {
        assert!(AltStack::map(1 << 62).is_none());
    }

    #[test]
    fn the_system_minimum_and_the_page_size_are_real() {
        assert!(minimum_signal_stack() >= libc::MINSIGSTKSZ);
        let page = page_size();
        assert!(page.is_power_of_two() && page >= 4096, "{page}");
    }

    #[test]
    fn a_thread_without_an_alternate_stack_gets_one_and_still_reports() {
        let out = child("stack_overflow::unix::tests::child_overflows_without_an_alternate_stack");
        assert_eq!(out.status.code(), Some(PANIC_EXIT_CODE), "{}", out.status);
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "panic: stack overflow\n"
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_overflows_without_an_alternate_stack() {
        only_in_child(|| {
            disable_signal_stack();
            run_entry(Box::new([]), || {
                let given = current_signal_stack();
                assert_eq!(given.ss_flags, 0);
                assert_eq!(
                    given.ss_size,
                    alt_stack_size(minimum_signal_stack(), page_size())
                );
                assert!(given.ss_size >= HANDLER_STACK);
                #[cfg(target_os = "linux")]
                {
                    let below = given.ss_sp as usize - 1;
                    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
                    let guard = mappings(&maps)
                        .find(|m| (m.start..m.end).contains(&below))
                        .unwrap();
                    assert_eq!(guard.permissions, "---p");
                    assert_eq!(guard.end - guard.start, page_size());
                }
                crate::stack_overflow::tests::recurse(0)
            });
        });
    }

    #[test]
    fn a_call_succeeded_only_when_it_returned_0() {
        assert_eq!(succeeded(0), Some(()));
        assert_eq!(succeeded(-1), None);
        assert_eq!(succeeded(libc::EINVAL), None);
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
