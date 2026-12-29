use super::{
    fex, kernel32,
    log::{debug_line, info_line},
    sdl, setupapi,
};
use min_hook_rs::{
    apply_queued, create_hook, initialize, queue_disable_hook, queue_enable_hook, ALL_HOOKS,
};
use std::ffi::{c_void, CStr};
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExA, LOAD_LIBRARY_SEARCH_APPLICATION_DIR,
    LOAD_LIBRARY_SEARCH_SYSTEM32,
};

pub(super) type SetOriginal = fn(*mut c_void) -> Result<(), String>;

pub(super) struct Hook {
    pub name: &'static str,
    pub target: *mut c_void,
    pub detour: *mut c_void,
    pub set_original: SetOriginal,
}

struct Module(HMODULE);

impl Module {
    // Keep a reference for the lifetime of the hooks. The attach worker runs
    // outside the loader lock, possibly before Steam has loaded SetupAPI.
    fn load(name: &CStr, search: u32) -> Result<Self, String> {
        let handle = unsafe { LoadLibraryExA(name.as_ptr().cast(), std::ptr::null_mut(), search) };
        if handle.is_null() {
            return Err(format!(
                "cannot load {name:?}: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(Self(handle))
    }

    fn hook(
        &self,
        name: &'static CStr,
        detour: *mut c_void,
        set_original: SetOriginal,
    ) -> Result<Hook, String> {
        let target = unsafe { GetProcAddress(self.0, name.as_ptr().cast()) }
            .ok_or_else(|| format!("missing export {name:?}"))?;
        Ok(Hook {
            name: name.to_str().expect("ASCII export name"),
            target: target as *mut c_void,
            detour,
            set_original,
        })
    }
}

pub fn install() -> Result<(), String> {
    initialize().map_err(|error| format!("minhook initialize failed: {error:?}"))?;
    let (backend, sdl_count) = if fex::active() {
        ("fex", install_groups(fex::prepare, fex::activate)?)
    } else {
        (
            "minhook",
            install_groups(prepare_minhook, activate_minhook)?,
        )
    };
    info_line(&format!(
        "[crosspuck] hook groups installed backend={backend} core_hid=true setupapi=true sdl_hooks={sdl_count}"
    ));
    Ok(())
}

// Resolve exports and build every trampoline before changing any entry.
// SDL is optional as a group. In particular, never publish synthetic devices
// without the matching consumers and free hooks.
fn install_groups<T>(
    prepare: fn(&Hook) -> Result<T, String>,
    activate: fn(&mut [T]) -> Result<(), String>,
) -> Result<usize, String> {
    let prepare_all = |hooks: &[Hook]| {
        hooks
            .iter()
            .map(|hook| prepare(hook).map_err(|e| format!("{}: {e}", hook.name)))
            .collect::<Result<Vec<_>, _>>()
    };
    let mut prepared = prepare_all(&win32_hooks()?)?;
    let sdl = sdl_hooks().and_then(|hooks| Ok((prepare_all(&hooks)?, hooks)));
    let optional = match sdl {
        Ok((entries, hooks)) => {
            prepared.extend(entries);
            hooks
        }
        Err(error) => {
            info_line(&format!("[crosspuck] SDL HID hooks skipped: {error}"));
            Vec::new()
        }
    };
    activate(&mut prepared)?;
    for hook in &optional {
        debug_line(&format!(
            "[crosspuck] optional hook installed SDL3.dll!{}",
            hook.name
        ));
    }
    Ok(optional.len())
}

fn prepare_minhook(hook: &Hook) -> Result<*mut c_void, String> {
    let original = create_hook(hook.target, hook.detour)
        .map_err(|error| format!("create hook failed: {error:?}"))?;
    (hook.set_original)(original)?;
    Ok(hook.target)
}

fn activate_minhook(targets: &mut [*mut c_void]) -> Result<(), String> {
    // CrossArch and Rosetta can use MinHook's thread suspension. Do it once
    // for the entire set, including only successfully prepared groups.
    for &target in targets.iter() {
        queue_enable_hook(target).map_err(|error| format!("queue hook failed: {error:?}"))?;
    }
    if let Err(error) = apply_queued() {
        let rollback = queue_disable_hook(ALL_HOOKS).and_then(|_| apply_queued());
        return Err(format!(
            "enable hooks failed: {error:?}, rollback: {rollback:?}"
        ));
    }
    Ok(())
}

fn win32_hooks() -> Result<Vec<Hook>, String> {
    let kernel32 = Module::load(c"kernel32.dll", LOAD_LIBRARY_SEARCH_SYSTEM32)?;
    let setupapi = Module::load(c"setupapi.dll", LOAD_LIBRARY_SEARCH_SYSTEM32)?;
    Ok(vec![
        kernel32.hook(
            c"CreateFileW",
            kernel32::detoured_create_file_w as *mut c_void,
            kernel32::set_original_create_file_w,
        )?,
        kernel32.hook(
            c"CreateFileA",
            kernel32::detoured_create_file_a as *mut c_void,
            kernel32::set_original_create_file_a,
        )?,
        kernel32.hook(
            c"ReadFile",
            kernel32::detoured_read_file as *mut c_void,
            kernel32::set_original_read_file,
        )?,
        kernel32.hook(
            c"WriteFile",
            kernel32::detoured_write_file as *mut c_void,
            kernel32::set_original_write_file,
        )?,
        kernel32.hook(
            c"CloseHandle",
            kernel32::detoured_close_handle as *mut c_void,
            kernel32::set_original_close_handle,
        )?,
        kernel32.hook(
            c"DeviceIoControl",
            kernel32::detoured_device_io_control as *mut c_void,
            kernel32::set_original_device_io_control,
        )?,
        setupapi.hook(
            c"SetupDiGetClassDevsW",
            setupapi::detoured_setupdi_get_class_devs_w as *mut c_void,
            setupapi::set_original_setupdi_get_class_devs_w,
        )?,
        setupapi.hook(
            c"SetupDiGetClassDevsA",
            setupapi::detoured_setupdi_get_class_devs_a as *mut c_void,
            setupapi::set_original_setupdi_get_class_devs_a,
        )?,
        setupapi.hook(
            c"SetupDiEnumDeviceInterfaces",
            setupapi::detoured_setupdi_enum_device_interfaces as *mut c_void,
            setupapi::set_original_setupdi_enum_device_interfaces,
        )?,
        setupapi.hook(
            c"SetupDiGetDeviceInterfaceDetailW",
            setupapi::detoured_setupdi_get_device_interface_detail_w as *mut c_void,
            setupapi::set_original_setupdi_get_device_interface_detail_w,
        )?,
        setupapi.hook(
            c"SetupDiGetDeviceInterfaceDetailA",
            setupapi::detoured_setupdi_get_device_interface_detail_a as *mut c_void,
            setupapi::set_original_setupdi_get_device_interface_detail_a,
        )?,
        setupapi.hook(
            c"SetupDiEnumDeviceInfo",
            setupapi::detoured_setupdi_enum_device_info as *mut c_void,
            setupapi::set_original_setupdi_enum_device_info,
        )?,
        setupapi.hook(
            c"SetupDiGetDeviceRegistryPropertyW",
            setupapi::detoured_setupdi_get_device_registry_property_w as *mut c_void,
            setupapi::set_original_setupdi_get_device_registry_property_w,
        )?,
        setupapi.hook(
            c"SetupDiGetDeviceRegistryPropertyA",
            setupapi::detoured_setupdi_get_device_registry_property_a as *mut c_void,
            setupapi::set_original_setupdi_get_device_registry_property_a,
        )?,
        setupapi.hook(
            c"SetupDiGetDeviceInstanceIdW",
            setupapi::detoured_setupdi_get_device_instance_id_w as *mut c_void,
            setupapi::set_original_setupdi_get_device_instance_id_w,
        )?,
        setupapi.hook(
            c"SetupDiGetDeviceInstanceIdA",
            setupapi::detoured_setupdi_get_device_instance_id_a as *mut c_void,
            setupapi::set_original_setupdi_get_device_instance_id_a,
        )?,
        setupapi.hook(
            c"SetupDiGetDevicePropertyW",
            setupapi::detoured_setupdi_get_device_property_w as *mut c_void,
            setupapi::set_original_setupdi_get_device_property_w,
        )?,
    ])
}

fn sdl_hooks() -> Result<Vec<Hook>, String> {
    let sdl = Module::load(
        c"SDL3.dll",
        LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
    )?;
    debug_line(&format!(
        "[crosspuck] SDL3.dll load for hid hooks -> {:p}",
        sdl.0
    ));
    let mut hooks = vec![
        sdl.hook(
            c"SDL_hid_close",
            sdl::detoured_sdl_hid_close as *mut c_void,
            sdl::set_original_sdl_hid_close,
        )?,
        sdl.hook(
            c"SDL_hid_set_nonblocking",
            sdl::detoured_sdl_hid_set_nonblocking as *mut c_void,
            sdl::set_original_sdl_hid_set_nonblocking,
        )?,
        sdl.hook(
            c"SDL_hid_read_timeout",
            sdl::detoured_sdl_hid_read_timeout as *mut c_void,
            sdl::set_original_sdl_hid_read_timeout,
        )?,
        sdl.hook(
            c"SDL_hid_read",
            sdl::detoured_sdl_hid_read as *mut c_void,
            sdl::set_original_sdl_hid_read,
        )?,
        sdl.hook(
            c"SDL_hid_write",
            sdl::detoured_sdl_hid_write as *mut c_void,
            sdl::set_original_sdl_hid_write,
        )?,
        sdl.hook(
            c"SDL_hid_get_feature_report",
            sdl::detoured_sdl_hid_get_feature_report as *mut c_void,
            sdl::set_original_sdl_hid_get_feature_report,
        )?,
        sdl.hook(
            c"SDL_hid_send_feature_report",
            sdl::detoured_sdl_hid_send_feature_report as *mut c_void,
            sdl::set_original_sdl_hid_send_feature_report,
        )?,
        sdl.hook(
            c"SDL_hid_free_enumeration",
            sdl::detoured_sdl_hid_free_enumeration as *mut c_void,
            sdl::set_original_sdl_hid_free_enumeration,
        )?,
        sdl.hook(
            c"SDL_hid_open_path",
            sdl::detoured_sdl_hid_open_path as *mut c_void,
            sdl::set_original_sdl_hid_open_path,
        )?,
        sdl.hook(
            c"SDL_hid_enumerate",
            sdl::detoured_sdl_hid_enumerate as *mut c_void,
            sdl::set_original_sdl_hid_enumerate,
        )?,
    ];
    // Older SDL builds may lack the optional rescan counter.
    if let Ok(counter) = sdl.hook(
        c"SDL_hid_device_change_count",
        sdl::detoured_sdl_hid_device_change_count as *mut c_void,
        sdl::set_original_sdl_hid_device_change_count,
    ) {
        hooks.push(counter);
    }
    Ok(hooks)
}
