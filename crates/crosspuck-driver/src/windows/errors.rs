use crosspuck_core::guest_driver::GuestDriverError;
use windows_sys::Win32::Foundation::{GetLastError, SetLastError, ERROR_INVALID_HANDLE};

pub const ERROR_DEVICE_NOT_CONNECTED_CODE: u32 = 1167;

pub unsafe fn set_last_error_for(error: &GuestDriverError) {
    let code = match error {
        GuestDriverError::InvalidHandle => ERROR_INVALID_HANDLE,
        GuestDriverError::DeviceNotConnected
        | GuestDriverError::HostBridge(_)
        | GuestDriverError::ProfileUnavailable(_)
        | GuestDriverError::StatePoisoned(_) => ERROR_DEVICE_NOT_CONNECTED_CODE,
    };
    SetLastError(code);
}

/// Native callers inspect the thread error after returning from a detour.
/// Logging can issue its own writes and overwrite e.g. ERROR_IO_PENDING.
pub fn preserve_last_error(diagnostics: impl FnOnce()) {
    let code = unsafe { GetLastError() };
    diagnostics();
    unsafe { SetLastError(code) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::ERROR_IO_PENDING;

    #[test]
    fn preserves_pending_io_across_diagnostics() {
        unsafe {
            SetLastError(ERROR_IO_PENDING);
            preserve_last_error(|| SetLastError(ERROR_INVALID_HANDLE));
            assert_eq!(GetLastError(), ERROR_IO_PENDING);
        }
    }
}
