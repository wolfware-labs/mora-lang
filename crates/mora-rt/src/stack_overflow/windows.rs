//! Stack overflow on Windows: a vectored exception handler, added once for
//! the process, catches the stack-overflow exception and passes every other
//! exception on. Each thread that runs the program sets stack aside for
//! the handler.

use std::sync::Once;

use mora_rt_core::panic::panicking;
use windows_sys::Win32::Foundation::EXCEPTION_STACK_OVERFLOW;
use windows_sys::Win32::Storage::FileSystem::WriteFile;
use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, SetThreadStackGuarantee, TerminateProcess,
};

use super::MESSAGE;
use crate::panic::PANIC_EXIT_CODE;

/// The stack each thread sets aside for the handler.
const HANDLER_STACK: u32 = 64 * 1024;

/// Adds the handler the first time.
static INSTALL: Once = Once::new();

/// Sets up the calling thread, and the process the first time.
pub(crate) fn prepare_thread() {
    INSTALL.call_once(|| {
        // SAFETY: `on_exception` has the signature of a vectored handler
        // and lives as long as the process.
        unsafe { AddVectoredExceptionHandler(1, Some(on_exception)) };
    });
    let mut size = HANDLER_STACK;
    // SAFETY: `size` is valid for reads and writes. A thread that already
    // set aside as much keeps it; a failure leaves the system's default.
    unsafe { SetThreadStackGuarantee(&mut size) };
}

/// The handler: reports a stack overflow and passes every other exception
/// on.
///
/// # Safety
///
/// Called by the system with the exception's pointers.
unsafe extern "system" fn on_exception(info: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system passes valid pointers to the exception's record.
    let code = unsafe { (*(*info).ExceptionRecord).ExceptionCode };
    if code == EXCEPTION_STACK_OVERFLOW {
        report();
    }
    EXCEPTION_CONTINUE_SEARCH
}

/// Writes [`MESSAGE`] to stderr in one write and ends the process at once;
/// an overflow while a panic is printed writes nothing more (§11.4).
fn report() -> ! {
    if !panicking() {
        let mut written = 0;
        // SAFETY: `MESSAGE` is readable for its length and `written` valid
        // for writes. Nothing is left to report a failed write to.
        unsafe {
            WriteFile(
                GetStdHandle(STD_ERROR_HANDLE),
                MESSAGE.as_ptr(),
                MESSAGE.len() as u32,
                &mut written,
                std::ptr::null_mut(),
            );
        }
    }
    // SAFETY: ending the calling process has no preconditions.
    unsafe { TerminateProcess(GetCurrentProcess(), PANIC_EXIT_CODE as u32) };
    // `TerminateProcess` does not return for the calling process.
    std::process::abort()
}
