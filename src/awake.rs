//! Keeps Windows awake while the game is being downloaded or checked: only
//! the keyboard and the mouse count for Windows, however much is going on.
//! The screen may still go dark.

use parking_lot::Mutex;

static HELD: Mutex<Option<Request>> = Mutex::new(None);

pub fn keep(on: bool) {
    let mut held = HELD.lock();
    if on != held.is_some() {
        *held = if on { Request::take().map_err(|e| crate::note!("Windows would not stay awake (error {})", e)).ok() } else { None };
    }
}

/// A power request of Windows: the system stays awake until it is dropped.
struct Request(isize);

impl Request {
    fn take() -> Result<Request, u32> {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Power::{PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest};
        use windows_sys::Win32::System::Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0};
        // What `powercfg /requests` gives as the reason.
        let mut reason = crate::util::wide("The game is being downloaded or checked");
        let context = REASON_CONTEXT {
            // POWER_REQUEST_CONTEXT_VERSION.
            Version: 0,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 { SimpleReasonString: reason.as_mut_ptr() },
        };
        unsafe {
            let handle = PowerCreateRequest(&context);
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                return Err(GetLastError());
            }
            // The system, not the display: the screen turns off as it would.
            if PowerSetRequest(handle, PowerRequestSystemRequired) == 0 {
                let code = GetLastError();
                CloseHandle(handle);
                return Err(code);
            }
            Ok(Request(handle as isize))
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::Power::{PowerClearRequest, PowerRequestSystemRequired};
        unsafe {
            PowerClearRequest(self.0 as HANDLE, PowerRequestSystemRequired);
            CloseHandle(self.0 as HANDLE);
        }
    }
}
