use super::{
    hooks,
    log::{debug_line, error_line, info_line, set_log_level},
    state,
};
use crosspuck_core::guest_driver::RuntimeConfig;
use std::ffi::c_void;
use std::panic;
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{FALSE, HINSTANCE, TRUE};
use windows_sys::Win32::System::LibraryLoader::{
    DisableThreadLibraryCalls, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_PIN,
};
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

#[no_mangle]
pub unsafe extern "system" fn DllMain(
    hinst: HINSTANCE,
    reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        // Hooks and the attach worker execute DLL code for the process lifetime.
        // Pin before spawning, so FreeLibrary cannot race their initialization.
        let mut module = std::ptr::null_mut();
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
            DllMain as *const () as *const u16,
            &mut module,
        ) == 0
        {
            return FALSE;
        }
        DisableThreadLibraryCalls(hinst);
        // If the OS cannot start a worker, keep native HID forwarding
        // available. Never panic or perform logging under the loader lock.
        let _ = std::thread::Builder::new().spawn(|| {
            if panic::catch_unwind(attach).is_err() {
                error_line("[crosspuck] attach worker panicked");
            }
        });
    }
    // No locks, network work, bridge drops or joins during process detach.
    TRUE
}

/// Optional explicit shutdown for callers outside the loader lock. The pinned
/// module and hooks remain valid; process detach never calls this blocking path.
#[no_mangle]
pub extern "system" fn CrossPuckShutdown() {
    if let Some(runtime) = state::runtime() {
        runtime.stop_connection_worker();
    }
}

fn attach() {
    let config = RuntimeConfig::driver_defaults();
    set_log_level(config.log_level);
    let host_bridge_enabled = config.host_bridge_enabled;
    let host_bridge_required = config.host_bridge_required;
    let trace_reports = config.trace_reports;
    let connect_timeout_ms = config.connect_timeout.as_millis();
    let handshake_timeout_ms = config.handshake_timeout.as_millis();
    let io_timeout_ms = config.io_timeout.as_millis();
    let reconnect_interval_ms = config.lazy_reconnect_interval.as_millis();
    let process = std::env::current_exe()
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "<unknown>".to_string());
    let bridge_connect_allowed =
        crate::connectivity::connection_worker_allowed(&process, host_bridge_enabled);
    // Helpers load the proxy too, but have no host session or virtual
    // profiles. Leave their system APIs and SDL initialization alone.
    if !bridge_connect_allowed {
        info_line(&format!(
            "[crosspuck] HID passthrough pid={} process={process}",
            std::process::id()
        ));
        return;
    }
    if let Err(error) = hooks::install() {
        error_line(&format!("[crosspuck] hook install failed: {error}"));
        return;
    }
    // Publish the runtime only after every mandatory hook is active. Calls
    // during installation and failed rollbacks can only see native devices.
    if !state::init_runtime(config) {
        debug_line("[crosspuck] driver runtime already initialized");
        return;
    }
    debug_line("[crosspuck] hook install ok");

    info_line(&format!(
        "[crosspuck] crosspuck-driver attached pid={} process={} host_bridge={} required={} trace={} bridge_connect_allowed={}",
        std::process::id(),
        process,
        host_bridge_enabled,
        host_bridge_required,
        trace_reports,
        bridge_connect_allowed
    ));
    debug_line(&format!(
        "[crosspuck] driver timeouts connect_ms={} handshake_ms={} io_ms={} reconnect_ms={}",
        connect_timeout_ms, handshake_timeout_ms, io_timeout_ms, reconnect_interval_ms
    ));
    state::run_connection_worker();
}
