//! Whether this process runs with administrator rights.

pub fn elevated() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

pub fn rehearsal() -> bool {
    false
}
