//! Stack overflow on Linux and macOS: one handler for `SIGSEGV` and
//! `SIGBUS`, installed once for the process, runs on an alternate signal
//! stack. A fault inside the guard region of the faulting thread's stack is
//! the overflow; any other fault goes to the action the signal had before.
//!
//! The handler reads only what it can read without a lock or an allocation:
//! where the calling thread's guard region is, in a thread-local [`Cell`]
//! set before the program runs, and the previous actions, stored once before
//! the handler is installed. On Linux the main thread's region hangs from
//! the end of its stack's mapping, which the handler reads from
//! `/proc/self/maps` when a fault comes, with `open`, `read` and `close`
//! into a buffer on its stack, so that startup does not pay for it.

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
    /// Where this thread's guard region is, an empty one until the thread
    /// is prepared.
    static GUARD: Cell<Guard> = const { Cell::new(Guard::Region(0, 0)) };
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
    // No other signal may cut the handler's read of `/proc/self/maps` short.
    // SAFETY: `sa_mask` is a signal set valid for writes.
    unsafe { libc::sigfillset(&mut action.sa_mask) };
    for signal in SIGNALS {
        // SAFETY: `action` names a handler with the `SA_SIGINFO`
        // signature, and its mask holds every signal.
        unsafe { libc::sigaction(signal, &action, ptr::null_mut()) };
    }
}

/// The handler: reports a fault in the calling thread's guard region as a
/// stack overflow, and passes any other fault on.
extern "C" fn on_fault(signal: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    // SAFETY: the system passes the fault's `siginfo_t`, as `SA_SIGINFO`
    // asks.
    let address = unsafe { (*info).si_addr() } as usize;
    let (start, end) = GUARD.get().region();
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
/// before: calls its handler with the mask and the action the system would
/// give it, on the runtime's alternate stack, see [`enter_handler_of`], or,
/// for the default action or none, restores it
/// and returns, so that the faulting instruction runs again and faults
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
            // SAFETY: `context` is the one the system passed.
            enter_handler_of(signal, previous, unsafe { interrupted_mask(context) });
            handler(signal, info, context);
        }
        handler => {
            // SAFETY: without `SA_SIGINFO` the handler takes the signal
            // alone.
            let handler =
                unsafe { std::mem::transmute::<libc::sighandler_t, extern "C" fn(c_int)>(handler) };
            // SAFETY: `context` is the one the system passed.
            enter_handler_of(signal, previous, unsafe { interrupted_mask(context) });
            handler(signal);
        }
    }
}

/// One past the highest signal number the system has.
#[cfg(target_os = "linux")]
const SIGNAL_END: c_int = 65;
/// One past the highest signal number the system has.
#[cfg(target_os = "macos")]
const SIGNAL_END: c_int = 32;

/// Does what the system does on entry to the handler of `previous` when it
/// delivers `signal` to a thread whose mask was `interrupted`, so that the
/// handler sees the mask and the action it would see had the system called
/// it. It runs on the runtime's alternate stack all the same, see
/// `SA_ONSTACK` below:
///
/// - The thread's mask becomes `interrupted`, the mask of the code the
///   fault interrupted, with the action's mask added, and `signal` unless
///   the action has `SA_NODEFER`. The runtime's handler runs with every
///   signal blocked instead, which a handler that jumps out without
///   restoring its mask would keep.
/// - `SA_RESETHAND` sets the action of `signal` back to the default one,
///   which also clears `SA_SIGINFO`, as POSIX asks. macOS's `sigaction`
///   does not hand the flag back in the action the runtime keeps, so there
///   the action stays.
///
/// The other flags need nothing more. `SA_SIGINFO` picks the arguments the
/// handler is called with. With `SA_ONSTACK` the system runs the
/// handler on the thread's alternate stack when it has one, which is where
/// the runtime's handler and so this one already run; without it the
/// system would run it on the stack that faulted, which the runtime cannot
/// switch to cheaply and which a handler has no way to tell from another
/// stack but `sigaltstack`. `SA_RESTART` restarts a system call the signal
/// cut short, and a fault comes from an instruction, not a call.
/// `SA_NOCLDSTOP` and `SA_NOCLDWAIT` are for `SIGCHLD` alone. Linux clears
/// the tag bits of the fault's address before the runtime's handler sees
/// it unless its own action has `SA_EXPOSE_TAGBITS`, so they cannot be
/// given back to a handler whose action asked for them; `SA_RESTORER` is
/// how the C library returns from a handler, which here returns to the
/// runtime's.
///
/// `sigismember`, `sigaddset`, `pthread_sigmask` and `sigaction` are
/// async-signal-safe (signal-safety(7)).
pub fn enter_handler_of(signal: c_int, previous: &libc::sigaction, interrupted: libc::sigset_t) {
    if previous.sa_flags & libc::SA_RESETHAND != 0 {
        // SAFETY: the default action has no handler to check.
        unsafe { libc::sigaction(signal, &DEFAULT_ACTION, ptr::null_mut()) };
    }
    let mut mask = interrupted;
    for other in 1..SIGNAL_END {
        // SAFETY: `sa_mask` is a valid signal set.
        if unsafe { libc::sigismember(&previous.sa_mask, other) } == 1 {
            // SAFETY: `mask` is a valid signal set.
            unsafe { libc::sigaddset(&mut mask, other) };
        }
    }
    if previous.sa_flags & libc::SA_NODEFER == 0 {
        // SAFETY: `mask` is a valid signal set.
        unsafe { libc::sigaddset(&mut mask, signal) };
    }
    // SAFETY: `mask` is a valid signal set; a null old set reads nothing
    // back.
    unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &mask, ptr::null_mut()) };
}

/// The mask of the code a signal interrupted, which the system keeps in
/// the context it passes the handler, to put back when the handler
/// returns.
///
/// # Safety
///
/// `context` is the context the system passed to an `SA_SIGINFO` handler.
#[cfg(target_os = "linux")]
unsafe fn interrupted_mask(context: *mut c_void) -> libc::sigset_t {
    // SAFETY: the system passes a `ucontext_t`, as the caller promises. It
    // fills the 64 signals it has of the mask and leaves the rest of the C
    // library's larger set as it was, readable, which the C library never
    // passes back to it.
    unsafe { (*context.cast::<libc::ucontext_t>()).uc_sigmask }
}

/// The start of the context macOS passes a handler, `struct
/// __darwin_ucontext` in `<sys/_types/_ucontext.h>`, as far as the mask:
/// the libc crate has no type for it.
#[cfg(target_os = "macos")]
#[repr(C)]
struct ContextStart {
    /// Whether the handler runs on the alternate stack.
    _onstack: c_int,
    /// The mask of the code the signal interrupted.
    sigmask: libc::sigset_t,
}

/// The mask of the code a signal interrupted, which the system keeps in
/// the context it passes the handler, to put back when the handler
/// returns.
///
/// # Safety
///
/// `context` is the context the system passed to an `SA_SIGINFO` handler.
#[cfg(target_os = "macos")]
unsafe fn interrupted_mask(context: *mut c_void) -> libc::sigset_t {
    // SAFETY: the system passes a `__darwin_ucontext`, as the caller
    // promises, which starts as `ContextStart` does.
    unsafe { (*context.cast::<ContextStart>()).sigmask }
}

/// The guard region around `low`, the lowest address of a thread's stack:
/// `guard` bytes, at least a page, on each side. The system puts the guard
/// pages below `low`; some systems count them inside the stack they report
/// instead, so the region reaches as far above it.
fn guard_region(low: usize, guard: usize, page: usize) -> (usize, usize) {
    let guard = guard.max(page);
    (low.saturating_sub(guard), low.saturating_add(guard))
}

/// Where the guard region of a thread's stack is, as the thread's setup
/// finds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guard {
    /// The start and end of the region; empty when the system does not say
    /// where the stack is.
    Region(usize, usize),
    /// The main thread's on Linux: a page, `page` bytes, on each side of the
    /// stack's lowest address, `limit` bytes below the end of its mapping,
    /// which the handler reads when a fault comes ([`read_stack_end`]).
    #[cfg(target_os = "linux")]
    BelowStackEnd {
        /// The stack's size limit (`RLIMIT_STACK`).
        limit: usize,
        /// The size of a page.
        page: usize,
    },
}

impl Guard {
    /// The start and end of the region, empty when it cannot be found. It
    /// makes only calls a signal handler may make, and allocates nothing.
    fn region(self) -> (usize, usize) {
        match self {
            Guard::Region(start, end) => (start, end),
            #[cfg(target_os = "linux")]
            Guard::BelowStackEnd { limit, page } => read_stack_end().map_or((0, 0), |end| {
                guard_region(end.saturating_sub(limit), 0, page)
            }),
        }
    }
}

/// Where the guard region of the calling thread's stack is; an empty
/// region when the system does not say where the stack is.
pub fn guard_of_this_thread() -> Guard {
    // SAFETY: neither call has preconditions.
    #[cfg(target_os = "linux")]
    if unsafe { libc::gettid() == libc::getpid() } {
        return main_thread_guard();
    }
    let (start, end) =
        stack_of_this_thread().map_or((0, 0), |(low, guard)| guard_region(low, guard, page_size()));
    Guard::Region(start, end)
}

/// The main thread's stack: it grows on demand up to its size limit
/// (`RLIMIT_STACK`) below the end of its mapping, the `[stack]` line of
/// `/proc/self/maps`, which is where the system stops it. Some C libraries
/// report only the part already in use as the main thread's stack, so the
/// limit is kept instead; the end of the mapping is read only when a fault
/// comes, so that a program pays nothing for it at startup. No region when
/// there is no limit, see [`stack_limit`].
#[cfg(target_os = "linux")]
fn main_thread_guard() -> Guard {
    let mut limit = libc::rlimit {
        rlim_cur: libc::RLIM_INFINITY,
        rlim_max: libc::RLIM_INFINITY,
    };
    // SAFETY: `limit` is valid for writes. A failure leaves no limit.
    unsafe { libc::getrlimit(libc::RLIMIT_STACK, &mut limit) };
    stack_limit(limit.rlim_cur).map_or(Guard::Region(0, 0), |limit| Guard::BelowStackEnd {
        limit,
        page: page_size(),
    })
}

/// The size limit of the main thread's stack, `limit`, in bytes. With no
/// limit the stack grows until it meets other memory, at an address no one
/// can say in advance, so there is no guard region, and an overflow ends
/// the process by the signal's previous action (§13.10).
#[cfg(target_os = "linux")]
fn stack_limit(limit: libc::rlim_t) -> Option<usize> {
    if limit == libc::RLIM_INFINITY {
        return None;
    }
    Some(usize::try_from(limit).unwrap_or(usize::MAX))
}

/// The bytes of `/proc/self/maps` the handler reads at a time, into a
/// buffer on its stack: few, since the alternate stack a thread had before
/// the runtime's setup may be as small as the system's default.
#[cfg(target_os = "linux")]
const MAPS_BUFFER: usize = 1024;

/// The end of the main thread's stack mapping, read from `/proc/self/maps`
/// with calls a signal handler may make (`open`, `read`, `close`), into a
/// buffer on the stack; `None` when the file cannot be read or has no
/// `[stack]` line.
#[cfg(target_os = "linux")]
pub fn read_stack_end() -> Option<usize> {
    // SAFETY: the path ends with a 0 byte. A failure gives -1, which `read`
    // and `close` refuse, so the scan below finds nothing.
    let file = unsafe {
        libc::open(
            c"/proc/self/maps".as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC,
        )
    };
    let mut buffer = [0u8; MAPS_BUFFER];
    let mut scan = StackEndScan::default();
    loop {
        // SAFETY: `buffer` is valid for writes of its length.
        let read = unsafe { libc::read(file, buffer.as_mut_ptr().cast(), buffer.len()) };
        // Nothing read is the end of the file; -1 a failure.
        let Ok(len @ 1..) = usize::try_from(read) else {
            break;
        };
        scan.feed(&buffer[..len]);
    }
    // SAFETY: `file` is the descriptor `open` gave, or -1.
    unsafe { libc::close(file) };
    scan.finish()
}

/// The longest address range of a mapping: two addresses of 16 hex digits
/// and the `-` between them.
#[cfg(target_os = "linux")]
const RANGE_MAX: usize = 2 * 16 + 1;

/// The name of the main thread's stack mapping.
#[cfg(target_os = "linux")]
const STACK_NAME: &[u8] = b"[stack]";

/// Finds the end of the first `[stack]` mapping in the text of
/// `/proc/self/maps`, fed to it in pieces split anywhere, without
/// allocating: of the line it is in, it keeps only the address range, the
/// first field, and the name, the sixth, each as far as a `[stack]` line's
/// reaches.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct StackEndScan {
    /// The fields of the line that have ended so far.
    fields: usize,
    /// Whether the last byte was inside a field.
    in_field: bool,
    /// The address range, as `7ffc8e1f0000-7ffc8e212000`.
    range: Field<RANGE_MAX>,
    /// The name, as `[stack]` or a file's path up to its first space.
    name: Field<{ STACK_NAME.len() }>,
    /// The end of the first `[stack]` mapping, once a line has given it.
    found: Option<usize>,
}

#[cfg(target_os = "linux")]
impl StackEndScan {
    /// Scans the next `bytes` of the text.
    fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if byte == b'\n' {
                self.end_line();
            } else if byte.is_ascii_whitespace() {
                if self.in_field {
                    self.fields = self.fields.saturating_add(1);
                }
                self.in_field = false;
            } else {
                self.in_field = true;
                match self.fields {
                    0 => self.range.push(byte),
                    5 => self.name.push(byte),
                    _ => {}
                }
            }
        }
    }

    /// Ends the line scanned so far: keeps its end when it is the first
    /// `[stack]` line, and starts the next.
    fn end_line(&mut self) {
        if self.name.get() == Some(STACK_NAME) {
            self.found = self.found.or(self.range.get().and_then(end_address));
        }
        *self = StackEndScan {
            found: self.found,
            ..StackEndScan::default()
        };
    }

    /// The end of the first `[stack]` mapping, once the whole text has been
    /// fed; its last line needs no newline.
    fn finish(mut self) -> Option<usize> {
        self.end_line();
        self.found
    }
}

/// The end of `range`, an address range as `7ffc8e1f0000-7ffc8e212000`;
/// `None` when it is not one.
#[cfg(target_os = "linux")]
fn end_address(range: &[u8]) -> Option<usize> {
    let (start, end) = std::str::from_utf8(range).ok()?.split_once('-')?;
    usize::from_str_radix(start, 16).ok()?;
    usize::from_str_radix(end, 16).ok()
}

/// A field of a line, kept when it has `N` bytes at most; a longer one is
/// not the field looked for.
#[cfg(target_os = "linux")]
struct Field<const N: usize> {
    /// The first `N` bytes of the field.
    bytes: [u8; N],
    /// The bytes the field has had, kept or not.
    len: usize,
}

#[cfg(target_os = "linux")]
impl<const N: usize> Default for Field<N> {
    fn default() -> Self {
        Field {
            bytes: [0; N],
            len: 0,
        }
    }
}

#[cfg(target_os = "linux")]
impl<const N: usize> Field<N> {
    /// Adds `byte` to the field.
    fn push(&mut self, byte: u8) {
        if let Some(slot) = self.bytes.get_mut(self.len) {
            *slot = byte;
        }
        self.len = self.len.saturating_add(1);
    }

    /// The field, or `None` when it is longer than `N` bytes.
    fn get(&self) -> Option<&[u8]> {
        self.bytes.get(..self.len)
    }
}

/// The lowest address of the calling thread's stack, a thread other than
/// the main one, and the size of the guard the system put below it, or
/// `None` when the system does not say: the system made the stack whole.
#[cfg(target_os = "linux")]
fn stack_of_this_thread() -> Option<(usize, usize)> {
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

/// What `sigaltstack` takes to turn the alternate signal stack off. POSIX
/// says the size is then ignored, but macOS's C library refuses one below
/// `MINSIGSTKSZ` with `ENOMEM` before the system sees the call, and would
/// leave the stack on.
const NO_SIGNAL_STACK: libc::stack_t = libc::stack_t {
    ss_sp: ptr::null_mut(),
    ss_flags: libc::SS_DISABLE,
    ss_size: libc::MINSIGSTKSZ,
};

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
            // SAFETY: disabling the alternate stack has no preconditions;
            // the thread is ending, so no handler of its runs on the stack
            // again.
            unsafe { libc::sigaltstack(&NO_SIGNAL_STACK, ptr::null_mut()) };
        }
        // SAFETY: `map` and `len` are the mapping `map` made, and nothing
        // uses it any more.
        unsafe { libc::munmap(self.map, self.len) };
    }
}

#[cfg(test)]
mod tests {
    use std::hint::black_box;
    use std::os::unix::process::ExitStatusExt;

    use mora_rt_core::panic::panic_without_location;

    use super::*;
    use crate::entry::run_entry;
    #[cfg(target_os = "linux")]
    use crate::test_util::forbid_allocation;
    use crate::test_util::{child, child_with_backtraces, child_with_env, only_in_child};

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

    /// What a handler installed before the runtime's sees while it runs,
    /// with a `?` for each answer: whether the thread blocks `SIGUSR1`, the
    /// signal and `SIGTERM`, and whether the signal's action is the
    /// default one.
    const SEEN: [u8; 32] = *b"usr1=? fault=? term=? default=?\n";

    /// [`SEEN`] with each `?` replaced by `1` for yes and `0` for no, in
    /// the order of `seen`.
    fn seen_line(seen: [bool; 4]) -> [u8; 32] {
        let mut line = SEEN;
        let mut seen = seen.into_iter();
        for byte in line.iter_mut().filter(|byte| **byte == b'?') {
            *byte = if seen.next() == Some(true) {
                b'1'
            } else {
                b'0'
            };
        }
        line
    }

    /// A handler installed before the runtime's that writes what it sees
    /// ([`SEEN`]) and ends the process.
    extern "C" fn previous_reporting(signal: c_int) {
        let mut mask = MaybeUninit::<libc::sigset_t>::zeroed();
        // SAFETY: a null new set only reads the thread's mask into `mask`,
        // which is valid for writes.
        unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, ptr::null(), mask.as_mut_ptr()) };
        // SAFETY: zeroed is a valid signal set, and the call filled it.
        let mask = unsafe { mask.assume_init() };
        // SAFETY: `mask` is a valid signal set.
        let blocked = |other| unsafe { libc::sigismember(&mask, other) } == 1;
        let mut action = MaybeUninit::<libc::sigaction>::zeroed();
        // SAFETY: a null new action only reads the current one into
        // `action`, which is valid for writes.
        unsafe { libc::sigaction(signal, ptr::null(), action.as_mut_ptr()) };
        // SAFETY: zeroed is a valid `sigaction`, and the call filled it.
        let default = unsafe { action.assume_init() }.sa_sigaction == libc::SIG_DFL;
        let line = seen_line([
            blocked(libc::SIGUSR1),
            blocked(signal),
            blocked(libc::SIGTERM),
            default,
        ]);
        // SAFETY: the line is readable for its length.
        unsafe { libc::write(libc::STDERR_FILENO, line.as_ptr().cast(), line.len()) };
        write_coverage_counts!();
        // SAFETY: `_exit` has no preconditions.
        unsafe { libc::_exit(PREVIOUS_CODE) }
    }

    /// [`previous_reporting`] with the `SA_SIGINFO` signature.
    extern "C" fn previous_reporting_with_info(
        signal: c_int,
        _: *mut libc::siginfo_t,
        _: *mut c_void,
    ) {
        previous_reporting(signal);
    }

    /// Sets the action of [`SIGNALS`] to `handler` with `flags` and a mask
    /// of `mask`, before the runtime installs its own.
    fn set_previous(handler: libc::sighandler_t, flags: c_int, mask: &[c_int]) {
        // SAFETY: zeroed is a valid `sigaction`.
        let mut action: libc::sigaction = unsafe { MaybeUninit::zeroed().assume_init() };
        action.sa_sigaction = handler;
        action.sa_flags = flags;
        // SAFETY: `sa_mask` is a signal set valid for writes.
        unsafe { libc::sigemptyset(&mut action.sa_mask) };
        for &signal in mask {
            // SAFETY: `sa_mask` is a valid signal set.
            unsafe { libc::sigaddset(&mut action.sa_mask, signal) };
        }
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
    /// the action the runtime finds to `handler` with `flags` and a mask of
    /// `mask`.
    fn fault_after(handler: libc::sighandler_t, flags: c_int, mask: &[c_int]) {
        only_in_child(|| {
            set_previous(handler, flags, mask);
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
        fault_after(handler as libc::sighandler_t, 0, &[]);
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_faults_after_a_handler_with_info() {
        let handler: extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) = previous_with_info;
        fault_after(handler as libc::sighandler_t, libc::SA_SIGINFO, &[]);
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_faults_by_default() {
        fault_after(libc::SIG_DFL, 0, &[]);
    }

    /// How a program sets up the action a probe child finds, and what its
    /// handler then sees.
    struct Probe {
        /// What the probe checks.
        name: &'static str,
        /// Whether the handler takes the `SA_SIGINFO` arguments.
        info: bool,
        /// The action's flags besides `SA_SIGINFO`.
        flags: c_int,
        /// The action's mask.
        mask: &'static [c_int],
        /// Whether the program blocks `SIGTERM` before the fault.
        blocks_term: bool,
        /// What the handler sees, in the order of [`SEEN`].
        seen: [bool; 4],
    }

    /// The probes, by their index in the child's [`PROBE_ENV`].
    const PROBES: [Probe; 6] = [
        Probe {
            name: "the program's mask and the action's",
            info: true,
            flags: 0,
            mask: &[libc::SIGUSR1],
            blocks_term: true,
            seen: [true, true, true, false],
        },
        Probe {
            name: "the program's mask and the action's, plain handler",
            info: false,
            flags: 0,
            mask: &[libc::SIGUSR1],
            blocks_term: true,
            seen: [true, true, true, false],
        },
        Probe {
            name: "no defer",
            info: true,
            flags: libc::SA_NODEFER,
            mask: &[libc::SIGUSR1],
            blocks_term: false,
            seen: [true, false, false, false],
        },
        Probe {
            name: "no defer, the signal in the action's mask",
            info: false,
            flags: libc::SA_NODEFER,
            mask: &[libc::SIGUSR1, libc::SIGSEGV, libc::SIGBUS],
            blocks_term: false,
            seen: [true, true, false, false],
        },
        Probe {
            name: "reset to the default",
            info: true,
            flags: libc::SA_RESETHAND,
            mask: &[],
            blocks_term: false,
            seen: [false, true, false, true],
        },
        Probe {
            name: "reset to the default, plain handler",
            info: false,
            flags: libc::SA_RESETHAND,
            mask: &[],
            blocks_term: true,
            seen: [false, true, true, true],
        },
    ];

    /// The environment variable that gives a probe child its probe.
    const PROBE_ENV: &str = "MORA_RT_PROBE";

    /// Sets up the probe [`PROBE_ENV`] names, as its program would.
    fn set_up_probe() {
        let index: usize = std::env::var(PROBE_ENV).unwrap().parse().unwrap();
        let probe = &PROBES[index];
        let handler = if probe.info {
            let handler: extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) =
                previous_reporting_with_info;
            handler as libc::sighandler_t
        } else {
            let handler: extern "C" fn(c_int) = previous_reporting;
            handler as libc::sighandler_t
        };
        let info = if probe.info { libc::SA_SIGINFO } else { 0 };
        set_previous(handler, info | probe.flags, probe.mask);
        if probe.blocks_term {
            // SAFETY: zeroed is a valid signal set.
            let mut term: libc::sigset_t = unsafe { MaybeUninit::zeroed().assume_init() };
            // SAFETY: `term` is a valid signal set; a null old set reads
            // nothing back.
            unsafe {
                libc::sigemptyset(&mut term);
                libc::sigaddset(&mut term, libc::SIGTERM);
                libc::pthread_sigmask(libc::SIG_BLOCK, &term, ptr::null_mut());
            }
        }
    }

    /// Whether `sigaction` hands back `SA_RESETHAND` for an action set with
    /// it, which the runtime needs to reset the action. macOS leaves the
    /// flag out (`sigaction` in XNU's `bsd/kern/kern_sig.c`), so there the
    /// action of a previous handler with it stays as it was.
    const RESET_REPORTED: bool = cfg!(target_os = "linux");

    #[test]
    fn the_system_hands_back_sa_resethand_only_where_it_is_reported() {
        let out = child("stack_overflow::unix::tests::child_reads_back_sa_resethand");
        assert_eq!(
            (out.status.code(), String::from_utf8_lossy(&out.stderr)),
            (Some(i32::from(RESET_REPORTED)), "".into())
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_reads_back_sa_resethand() {
        only_in_child(|| {
            let handler: extern "C" fn(c_int) = previous;
            set_previous(handler as libc::sighandler_t, libc::SA_RESETHAND, &[]);
            let mut action = MaybeUninit::<libc::sigaction>::zeroed();
            // SAFETY: a null new action only reads the current one into
            // `action`, which is valid for writes.
            let code = unsafe { libc::sigaction(SIGNALS[0], ptr::null(), action.as_mut_ptr()) };
            assert_eq!(code, 0);
            // SAFETY: zeroed is a valid `sigaction`, and the call filled it.
            let flags = unsafe { action.assume_init() }.sa_flags;
            std::process::exit(i32::from(flags & libc::SA_RESETHAND != 0));
        });
    }

    #[test]
    fn a_previous_handler_sees_what_it_sees_when_the_system_calls_it() {
        // Every probe runs before the check, so a failure lists them all.
        let (mut seen, mut expected) = (Vec::new(), Vec::new());
        for (index, probe) in PROBES.iter().enumerate() {
            for child in [
                "child_probe_by_the_system",
                "child_probe_through_the_runtime",
            ] {
                let mut sees = probe.seen;
                if child == "child_probe_through_the_runtime" {
                    sees[3] &= RESET_REPORTED;
                }
                let line = String::from_utf8_lossy(&seen_line(sees)).into_owned();
                let out = child_with_env(
                    &format!("stack_overflow::unix::tests::{child}"),
                    PROBE_ENV,
                    &index.to_string(),
                );
                let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
                seen.push((probe.name, child, out.status.code(), stderr));
                expected.push((probe.name, child, Some(PREVIOUS_CODE), line));
            }
        }
        assert_eq!(seen, expected);
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_probe_by_the_system() {
        only_in_child(|| {
            set_up_probe();
            fault();
        });
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_probe_through_the_runtime() {
        only_in_child(|| {
            set_up_probe();
            run_entry(Box::new([]), || {
                fault();
                0
            });
        });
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

    /// The stack the overflow test leaves its panic, above the lowest
    /// address of the thread's stack: enough for the panic's text, which
    /// takes under 3 KiB, and far too little to symbolize a backtrace,
    /// which takes tens of KiB, whatever the system and its page size.
    const PANIC_ROOM: usize = 8 * 1024;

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
            // A stack of known size, above the system's least on every
            // target.
            let thread = std::thread::Builder::new()
                .stack_size(256 * 1024)
                .spawn(|| {
                    run_entry(Box::new([]), || {
                        let (low, _) = stack_of_this_thread().unwrap();
                        descend_to(low + PANIC_ROOM, || {
                            panic_without_location(format_args!("first"))
                        })
                    })
                })
                .unwrap();
            let _ = thread.join();
        });
    }

    /// Recurses until the stack reaches below `bottom`, then calls `then`.
    /// As in `stack_overflow::tests::recurse`, the call goes through a
    /// pointer the compiler cannot see through and its result is used after
    /// it, so an optimized build cannot make it a tail call that reuses the
    /// frame and never descends.
    fn descend_to(bottom: usize, then: fn() -> !) -> i32 {
        let frame = black_box([0u8; 256]);
        if (frame.as_ptr() as usize) < bottom {
            then()
        }
        let deeper: fn(usize, fn() -> !) -> i32 = black_box(descend_to);
        deeper(bottom, then).wrapping_add(i32::from(frame[0]))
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

    /// A line of `/proc/self/maps`.
    #[cfg(target_os = "linux")]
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

    /// The mappings `maps`, the text of `/proc/self/maps`, lists, in its
    /// order; a line that is not one is left out. A test's reader, which
    /// allocates; the handler has its own, [`StackEndScan`].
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
    fn the_main_stack_reaches_its_size_limit_below_where_it_is_now() {
        let (now, _) = stack_now();
        let (start, end) = main_thread_guard().region();
        // No limit, no region.
        let limited = stack_rlimit() != libc::RLIM_INFINITY;
        assert_eq!(start < end && end <= now, limited, "{start:#x}..{end:#x}");
    }

    /// The end of the `[stack]` mapping in `maps` fed to a scan in pieces of
    /// `piece` bytes.
    #[cfg(target_os = "linux")]
    fn stack_end_in_pieces(maps: &[u8], piece: usize) -> Option<usize> {
        let mut scan = StackEndScan::default();
        for chunk in maps.chunks(piece) {
            scan.feed(chunk);
        }
        scan.finish()
    }

    /// The end of the `[stack]` mapping in `maps` fed to a scan whole.
    #[cfg(target_os = "linux")]
    fn stack_end(maps: &str) -> Option<usize> {
        stack_end_in_pieces(maps.as_bytes(), maps.len().max(1))
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_main_stack_ends_where_its_mapping_does_however_the_reads_split_the_text() {
        for piece in 1..=MAPS.len() {
            assert_eq!(
                stack_end_in_pieces(MAPS.as_bytes(), piece),
                Some(0x7ffc_8e21_2000),
                "pieces of {piece}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn no_stack_end_without_a_stack_line() {
        assert_eq!(stack_end(""), None);
        assert_eq!(stack_end("\n\n"), None);
        assert_eq!(
            stack_end("55d0c0a00000-55d0c0a21000 r--p 00000000 08:02 1234 /usr/bin/program\n"),
            None
        );
        // A mapping with no name, and the name in another field.
        assert_eq!(
            stack_end("7ffc8e1f0000-7ffc8e212000 rw-p 0 00:00 0\n"),
            None
        );
        assert_eq!(
            stack_end("7ffc8e1f0000-7ffc8e212000 [stack] 0 00:00 0 x\n"),
            None
        );
        // A file whose path has a space before `[stack]`: the name is the
        // path up to the space.
        assert_eq!(stack_end("1000-2000 r--p 0 08:02 7 /tmp/a [stack]\n"), None);
        // Names that start like it.
        assert_eq!(stack_end("1000-2000 rw-p 0 00:00 0 [stac\n"), None);
        assert_eq!(stack_end("1000-2000 rw-p 0 00:00 0 [stack]]\n"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_last_line_needs_no_newline() {
        assert_eq!(stack_end("1000-2000 rw-p 0 00:00 0 [stack]"), Some(0x2000));
        assert_eq!(
            stack_end_in_pieces(b"1000-2000 rw-p 0 00:00 0 [stack]", 3),
            Some(0x2000)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn fields_are_split_by_any_run_of_spaces_and_tabs() {
        assert_eq!(
            stack_end("1000-2000\trw-p  0 \t00:00 0\t\t[stack]  \n"),
            Some(0x2000)
        );
        assert_eq!(
            stack_end("  1000-2000 rw-p 0 00:00 0 [stack]\n"),
            Some(0x2000)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_first_stack_line_counts() {
        let maps = "1000-2000 rw-p 0 00:00 0 [stack]\n3000-4000 rw-p 0 00:00 0 [stack]\n";
        assert_eq!(stack_end(maps), Some(0x2000));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_stack_line_needs_an_address_range_first() {
        for range in [
            "x-2000",
            "1000",
            "1000-",
            "-2000",
            "1000-2x",
            "1000-2000-3000",
        ] {
            let line = format!("{range} rw-p 0 00:00 0 [stack]\n");
            assert_eq!(stack_end(&line), None, "{line}");
        }
        // The widest range there is, and one digit more.
        assert_eq!(
            stack_end("ffffffffffff0000-ffffffffffffffff rw-p 0 00:00 0 [stack]"),
            Some(usize::MAX)
        );
        assert_eq!(
            stack_end("0ffffffffffff0000-ffffffffffffffff rw-p 0 00:00 0 [stack]"),
            None
        );
        // An end past the largest address.
        assert_eq!(
            stack_end("1000-10000000000000000 rw-p 0 00:00 0 [stack]"),
            None
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_line_longer_than_a_read_is_skipped_whole() {
        let path = "/a-very-long-directory-name".repeat(200);
        assert!(path.len() > 2 * MAPS_BUFFER);
        let maps = format!(
            "1000-2000 r--p 0 08:02 7 {path}\n\
             3000-4000 r--p 0 08:02 7 {path}[stack]\n\
             5000-6000 r--p 0 08:02 7 [stack]{path}\n\
             7000-8000 rw-p 0 00:00 0 [stack]\n"
        );
        assert_eq!(
            stack_end_in_pieces(maps.as_bytes(), MAPS_BUFFER),
            Some(0x8000)
        );
        assert_eq!(stack_end_in_pieces(maps.as_bytes(), 7), Some(0x8000));
    }

    /// The start and end of the main thread's stack mapping, read as a test
    /// may.
    #[cfg(target_os = "linux")]
    fn stack_now() -> (usize, usize) {
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        let stack = mappings(&maps).find(|m| m.name == "[stack]").unwrap();
        (stack.start, stack.end)
    }

    /// The calling process's limit on the main thread's stack.
    #[cfg(target_os = "linux")]
    fn stack_rlimit() -> libc::rlim_t {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `limit` is valid for writes.
        let code = unsafe { libc::getrlimit(libc::RLIMIT_STACK, &mut limit) };
        assert_eq!(code, 0);
        limit.rlim_cur
    }

    /// What the main thread's setup keeps of its stack.
    #[cfg(target_os = "linux")]
    fn main_guard_expected() -> Guard {
        let limit = stack_rlimit();
        (limit != libc::RLIM_INFINITY)
            .then_some(limit)
            .map_or(Guard::Region(0, 0), |limit| Guard::BelowStackEnd {
                limit: usize::try_from(limit).unwrap(),
                page: page_size(),
            })
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_fault_time_read_finds_the_end_of_the_main_stack() {
        let (_, end) = stack_now();
        assert_eq!(read_stack_end(), Some(end));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_size_limit_bounds_the_main_stack_unless_there_is_none() {
        assert_eq!(stack_limit(8 << 20), Some(8 << 20));
        assert_eq!(stack_limit(0), Some(0));
        assert_eq!(stack_limit(libc::RLIM_INFINITY), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_main_thread_keeps_only_its_size_limit_at_setup() {
        assert_eq!(main_thread_guard(), main_guard_expected());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn at_a_fault_the_main_guard_region_is_a_page_around_the_size_limit_below_the_stack_end() {
        let (_, end) = stack_now();
        let page = page_size();
        let limit = 8 << 20;
        let low = end - limit;
        assert_eq!(
            Guard::BelowStackEnd { limit, page }.region(),
            (low - page, low + page)
        );
        // A limit larger than the address space starts the stack at 0.
        assert_eq!(
            Guard::BelowStackEnd {
                limit: usize::MAX,
                page
            }
            .region(),
            (0, page)
        );
        assert_eq!(Guard::Region(3, 9).region(), (3, 9));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_main_guard_is_found_at_a_fault_without_allocating() {
        let out =
            child("stack_overflow::unix::tests::child_finds_the_main_guard_without_allocating");
        assert_eq!(out.status.code(), Some(0), "{}", out.status);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "runs in a child process"]
    fn child_finds_the_main_guard_without_allocating() {
        only_in_child(|| {
            let page = page_size();
            let (_, end) = stack_now();
            let low = end - (8 << 20);
            let expected = (low - page, low + page);
            let guard = Guard::BelowStackEnd {
                limit: 8 << 20,
                page,
            };
            let setup_expected = main_guard_expected();
            forbid_allocation();
            let setup = main_thread_guard();
            let found = guard.region();
            // Exits at once: the test harness allocates after a test.
            write_coverage_counts!();
            let code = c_int::from(found != expected) | (c_int::from(setup != setup_expected) << 1);
            // SAFETY: `_exit` has no preconditions.
            unsafe { libc::_exit(code) }
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_setup_reads_no_file_and_the_fault_time_read_fails_without_one() {
        let out = child("stack_overflow::unix::tests::child_has_no_file_to_open");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{stderr}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "runs in a child process"]
    fn child_has_no_file_to_open() {
        only_in_child(|| {
            let expected = main_guard_expected();
            let mut files = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            // SAFETY: `files` is valid for writes.
            let code = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut files) };
            assert_eq!(code, 0);
            let none = libc::rlimit {
                rlim_cur: 0,
                rlim_max: files.rlim_max,
            };
            // SAFETY: `none` is a valid limit, below the hard one.
            assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &none) }, 0);
            let (setup, end) = (main_thread_guard(), read_stack_end());
            // SAFETY: `files` is the limit the process had.
            assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &files) }, 0);
            assert_eq!(setup, expected);
            assert_eq!(end, None);
        });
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
        set_signal_stack(&NO_SIGNAL_STACK);
        had
    }

    /// Whether the page at `address` is mapped: `msync` fails with
    /// `ENOMEM` on a page that is not, on Linux and macOS alike, where
    /// `mincore` succeeds on one on macOS.
    fn is_mapped(address: *mut c_void) -> bool {
        // SAFETY: `msync` of a page that may not be mapped only reports it.
        unsafe { libc::msync(address, page_size(), libc::MS_ASYNC) == 0 }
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
                assert!(is_mapped(given.ss_sp));
                drop(stack);
                assert_ne!(current_signal_stack().ss_flags & libc::SS_DISABLE, 0);
                assert!(!is_mapped(given.ss_sp));
                set_signal_stack(&had);

                // A stack the thread does not use leaves the one it does.
                let stack = AltStack::map(HANDLER_STACK).unwrap();
                let unused = stack.signal_stack().ss_sp;
                assert!(is_mapped(unused));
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
    fn turning_the_alternate_stack_off_passes_a_size_macos_takes() {
        assert_eq!(NO_SIGNAL_STACK.ss_flags, libc::SS_DISABLE);
        const { assert!(NO_SIGNAL_STACK.ss_size >= libc::MINSIGSTKSZ) };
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
    fn the_handler_runs_with_every_other_signal_blocked() {
        prepare_thread();
        let handler: extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) = on_fault;
        for signal in SIGNALS {
            let mut action = MaybeUninit::<libc::sigaction>::zeroed();
            // SAFETY: a null new action only reads the current one into
            // `action`, which is valid for writes.
            unsafe { libc::sigaction(signal, ptr::null(), action.as_mut_ptr()) };
            // SAFETY: zeroed is a valid `sigaction`, and the call filled it.
            let action = unsafe { action.assume_init() };
            assert_eq!(action.sa_sigaction, handler as libc::sighandler_t);
            // Every standard signal but the two no mask can hold.
            for other in (1..32).filter(|s| ![libc::SIGKILL, libc::SIGSTOP].contains(s)) {
                // SAFETY: `sa_mask` is a valid signal set.
                let blocked = unsafe { libc::sigismember(&action.sa_mask, other) };
                assert_eq!(blocked, 1, "signal {other} while {signal} is handled");
            }
        }
    }

    #[test]
    fn a_thread_gets_a_guard_region_below_its_own_stack() {
        prepare_thread();
        let local = 0u8;
        let here = ptr::from_ref(&local) as usize;
        let (start, end) = GUARD.get().region();
        assert!(start < end, "{start:#x}..{end:#x}");
        assert!(end <= here, "{start:#x}..{end:#x} above {here:#x}");
    }
}
