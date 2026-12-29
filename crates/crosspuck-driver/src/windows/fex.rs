//! MinHook's normal enable path suspends every other thread. Under FEX,
//! suspending a DXGI worker during startup can crash Steam. Publish just one
//! aligned jump per known thunk and never suspend the translator's threads.

use super::hooks::{Hook, SetOriginal};
use crate::wine_thunk::{use_fex_hooks, ThunkPatch, ENTRY_SIZE};
use min_hook_rs::buffer::{allocate_buffer, free_buffer, MEMORY_SLOT_SIZE};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::System::{
    Diagnostics::Debug::FlushInstructionCache,
    LibraryLoader::{GetModuleHandleA, GetProcAddress},
    Memory::{
        VirtualProtect, VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE_READ,
        PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD,
    },
    Threading::GetCurrentProcess,
};

pub(super) fn active() -> bool {
    let emulator = std::env::var("CX_X86_EMULATOR").ok();
    unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
        let wine = !ntdll.is_null()
            && GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()).is_some();
        let xtajit = !GetModuleHandleA(c"xtajit64.dll".as_ptr().cast()).is_null();
        use_fex_hooks(wine, xtajit, emulator.as_deref())
    }
}

pub(super) struct Prepared {
    name: &'static str,
    entry: *mut u8,
    patch: ThunkPatch,
    slot: *mut c_void,
    set_original: SetOriginal,
    published: bool,
    installed: bool,
    restore: Option<u32>,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        // A published trampoline can still be in use after rollback.
        if !self.published {
            free_buffer(self.slot);
        }
    }
}

pub(super) fn prepare(hook: &Hook) -> Result<Prepared, String> {
    // The fixed export list comes from modules retained by the attach worker.
    // A 16-byte aligned entry fits on one page. Never read an execute-only
    // page or consume another component's guard-page exception.
    let entry = hook.target.cast::<u8>();
    let mut page = MEMORY_BASIC_INFORMATION::default();
    if !entry.addr().is_multiple_of(ENTRY_SIZE)
        || unsafe {
            VirtualQuery(
                hook.target,
                &mut page,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        } == 0
        || page.State != MEM_COMMIT
        || page.Protect & PAGE_GUARD != 0
        || page.Protect & (PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY) == 0
    {
        return Err("unaligned or unreadable executable thunk".into());
    }

    const _: () = assert!(MEMORY_SLOT_SIZE >= ENTRY_SIZE + size_of::<*mut c_void>());
    let bytes = unsafe { entry.cast::<[u8; ENTRY_SIZE]>().read_volatile() };
    let slot = allocate_buffer(hook.target).map_err(|err| format!("trampoline: {err:?}"))?;
    let patch =
        ThunkPatch::prepare(entry.addr(), bytes, slot.addr()).inspect_err(|_| free_buffer(slot))?;
    let prepared = Prepared {
        name: hook.name,
        entry,
        patch,
        slot,
        set_original: hook.set_original,
        published: false,
        installed: false,
        restore: None,
    };
    unsafe {
        slot.cast::<[u8; ENTRY_SIZE]>()
            .write(prepared.patch.trampoline);
        slot.byte_add(ENTRY_SIZE)
            .cast::<*mut c_void>()
            .write(hook.detour);
        if FlushInstructionCache(GetCurrentProcess(), slot, MEMORY_SLOT_SIZE) == 0 {
            return Err("failed to flush trampoline".into());
        }
    }
    Ok(prepared)
}

pub(super) fn activate(hooks: &mut [Prepared]) -> Result<(), String> {
    for hook in hooks.iter_mut() {
        (hook.set_original)(hook.slot)?;
        hook.published = true;
    }

    for index in 0..hooks.len() {
        if let Err(error) = hooks[index].update(true) {
            let mut message = format!("{}: {error}", hooks[index].name);
            // Include the failing entry if the write succeeded but restoring
            // page protection or flushing the instruction cache failed.
            for hook in hooks[..=index].iter_mut().rev() {
                if hook.installed || hook.restore.is_some() {
                    if let Err(reason) = hook.update(false) {
                        message.push_str(&format!(", rollback {}: {reason}", hook.name));
                    }
                }
            }
            return Err(message);
        }
    }
    Ok(())
}

impl Prepared {
    fn update(&mut self, enable: bool) -> Result<(), &'static str> {
        // Both directions use compare-exchange so rollback never overwrites
        // a different patch. Wine's untouched prologue is outside this word.
        let patch = &self.patch;
        let word = unsafe { self.entry.add(patch.word_offset).cast::<u64>() };
        let mut previous = 0;
        unsafe {
            if VirtualProtect(word.cast(), 8, PAGE_EXECUTE_READWRITE, &mut previous) == 0 {
                return Err("cannot write thunk");
            }
            let protection = *self.restore.get_or_insert(previous);
            let changed = if self.installed == enable {
                // A previous attempt only changed the page protection.
                false
            } else {
                let prefix_ok = patch.word_offset == 0
                    || AtomicU64::from_ptr(self.entry.cast()).load(Ordering::SeqCst)
                        == self.slot.cast::<u64>().read();
                let (from, to) = if enable {
                    (patch.expected, patch.replacement)
                } else {
                    (patch.replacement, patch.expected)
                };
                prefix_ok
                    && AtomicU64::from_ptr(word)
                        .compare_exchange(from, to, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok()
            };
            if changed {
                self.installed = enable;
            }
            if VirtualProtect(word.cast(), 8, protection, &mut previous) != 0 {
                self.restore = None;
            }
            if changed && FlushInstructionCache(GetCurrentProcess(), word.cast(), 8) == 0 {
                return Err("failed to flush thunk");
            }
            if self.restore.is_some() {
                return Err("failed to restore thunk protection");
            }
            if self.installed != enable {
                return Err("thunk changed during installation");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        VirtualAlloc, VirtualFree, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
    };

    // Private memory only. No real exports are patched by these tests.
    const WINE: [u8; ENTRY_SIZE] = [
        0x48, 0x8b, 0xc4, 0x48, 0x89, 0x58, 0x20, 0x55, 0x5d, 0xe9, 0x6e, 0xa1, 0xfc, 0xff, 0xcc,
        0xcc,
    ];

    struct Page(*mut u8);

    impl Page {
        fn new() -> Self {
            let ptr = unsafe {
                VirtualAlloc(
                    std::ptr::null(),
                    4096,
                    MEM_RESERVE | MEM_COMMIT,
                    PAGE_EXECUTE_READWRITE,
                )
            };
            assert!(!ptr.is_null());
            Self(ptr.cast())
        }

        fn hook(&self, index: usize) -> Hook {
            let entry = unsafe { self.0.add(index * ENTRY_SIZE) };
            unsafe { entry.cast::<[u8; ENTRY_SIZE]>().write(WINE) };
            Hook {
                name: "fixture",
                target: entry.cast(),
                detour: std::ptr::null_mut(),
                set_original: |_| Ok(()),
            }
        }

        fn protect(&self, protection: u32) -> u32 {
            let mut old = 0;
            assert_ne!(
                unsafe { VirtualProtect(self.0.cast(), 4096, protection, &mut old) },
                0
            );
            old
        }
    }

    impl Drop for Page {
        fn drop(&mut self) {
            unsafe { VirtualFree(self.0.cast(), 0, MEM_RELEASE) };
        }
    }

    #[test]
    fn rejects_unreadable_or_non_executable_pages_before_copying() {
        let page = Page::new();
        let hook = page.hook(0);
        page.protect(PAGE_READWRITE);
        assert!(prepare(&hook).is_err());
        page.protect(PAGE_EXECUTE_READ | PAGE_GUARD);
        assert!(prepare(&hook).is_err());
        assert_eq!(page.protect(PAGE_READWRITE), PAGE_EXECUTE_READ | PAGE_GUARD);
    }

    #[test]
    fn detects_changed_prefix_or_jump_and_restores_earlier_hooks_and_protection() {
        for byte in [0, 10] {
            let page = Page::new();
            let mut hooks = [
                prepare(&page.hook(0)).unwrap(),
                prepare(&page.hook(1)).unwrap(),
            ];
            let mut changed = WINE;
            changed[byte] ^= 1;
            unsafe { hooks[1].entry.cast::<[u8; ENTRY_SIZE]>().write(changed) };
            page.protect(PAGE_EXECUTE_READ);
            assert!(activate(&mut hooks).unwrap_err().contains("thunk changed"));
            assert_eq!(page.protect(PAGE_READWRITE), PAGE_EXECUTE_READ);
            assert!(!hooks[0].installed && !hooks[1].installed);
            unsafe {
                assert_eq!(hooks[0].entry.cast::<[u8; ENTRY_SIZE]>().read(), WINE);
                assert_eq!(hooks[1].entry.cast::<[u8; ENTRY_SIZE]>().read(), changed);
            }
        }
    }

    #[test]
    fn rollback_does_not_overwrite_a_later_change() {
        let page = Page::new();
        let mut hook = prepare(&page.hook(0)).unwrap();
        hook.update(true).unwrap();
        let mut changed = WINE;
        changed[10] ^= 1;
        unsafe { page.0.cast::<[u8; ENTRY_SIZE]>().write(changed) };
        assert!(hook.update(false).is_err());
        assert_eq!(unsafe { page.0.cast::<[u8; ENTRY_SIZE]>().read() }, changed);
    }
}
