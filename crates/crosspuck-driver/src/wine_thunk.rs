//! Entry thunks used by CrossOver ARM64 Wine and Steam's x64 SDL3.
//! Keep this byte-level planning separate from the Windows memory operations.

pub(crate) const ENTRY_SIZE: usize = 16;

/// Preview loads xtajit64 for both ARM64 engines. FEX is also used when
/// no emulator is explicitly configured. Rosetta runs x86 Wine without it.
pub(crate) fn use_fex_hooks(wine: bool, xtajit: bool, emulator: Option<&str>) -> bool {
    wine && xtajit && !emulator.is_some_and(|name| name.eq_ignore_ascii_case("crossarch"))
}

pub(crate) struct ThunkPatch {
    pub trampoline: [u8; ENTRY_SIZE],
    pub word_offset: usize,
    pub expected: u64,
    pub replacement: u64,
}

impl ThunkPatch {
    /// The slot holds the relocated entry followed by a pointer to the detour.
    pub fn prepare(
        entry: usize,
        bytes: [u8; ENTRY_SIZE],
        slot: usize,
    ) -> Result<Self, &'static str> {
        if !entry.is_multiple_of(ENTRY_SIZE) || !slot.is_multiple_of(8) {
            return Err("unaligned thunk or trampoline");
        }
        // (offset of the original disp32, offset of the new FF 25 instruction)
        let (operand, jump) = match bytes {
            // jmp [rip + disp32], with or without REX.W. Keep the indirection
            // in the original, as SDL can replace its dispatch table at runtime.
            [0xff, 0x25, _, _, _, _, 0, 0, ..] => (2, 0),
            [0x48, 0xff, 0x25, _, _, _, _, 0xcc, ..] => (3, 1),
            // mov rax,rsp; mov [rax+0x20],rbx; push rbp; pop rbp; jmp rel32
            // Wine's direct branch transitions into ARM64 code. Use an indirect
            // jump for the x64 detour, consuming one byte of trailing padding.
            [0x48, 0x8b, 0xc4, 0x48, 0x89, 0x58, 0x20, 0x55, 0x5d, 0xe9, _, _, _, _, 0xcc, 0xcc] => {
                (10, 9)
            }
            _ => return Err("unsupported Wine or SDL entry thunk"),
        };

        let mut trampoline = bytes;
        let old = i32::from_le_bytes(bytes[operand..operand + 4].try_into().unwrap());
        // Reject an inline jump target (including an existing detour) that
        // aliases this entry. The original must remain callable after patching.
        let target_offset = (operand + 4) as i64 + i64::from(old);
        if (-7..ENTRY_SIZE as i64).contains(&target_offset) {
            return Err("original target overlaps thunk");
        }
        let delta = entry as i128 - slot as i128;
        let relocated =
            i32::try_from(delta + i128::from(old)).map_err(|_| "original target out of range")?;
        trampoline[operand..operand + 4].copy_from_slice(&relocated.to_le_bytes());

        // Every old instruction boundary remains valid, even when another
        // thread has already executed part of the ARM64EC prologue.
        let pointer = slot as i128 + ENTRY_SIZE as i128;
        let next_ip = entry as i128 + jump as i128 + 6;
        let displacement =
            i32::try_from(pointer - next_ip).map_err(|_| "detour pointer out of range")?;
        let mut patched = bytes;
        patched[jump..jump + 2].copy_from_slice(&[0xff, 0x25]);
        patched[jump + 2..jump + 6].copy_from_slice(&displacement.to_le_bytes());
        let word_offset = jump & !7;
        let word = |data: [u8; ENTRY_SIZE]| {
            u64::from_le_bytes(data[word_offset..word_offset + 8].try_into().unwrap())
        };
        Ok(Self {
            trampoline,
            word_offset,
            expected: word(bytes),
            replacement: word(patched),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: usize = 0x6ff3_260a_0550;
    const WINE: [u8; 16] = [
        0x48, 0x8b, 0xc4, 0x48, 0x89, 0x58, 0x20, 0x55, 0x5d, 0xe9, 0x6e, 0xa1, 0xfc, 0xff, 0xcc,
        0xcc,
    ];

    #[test]
    fn selects_only_wine_with_xtajit_and_without_crossarch() {
        assert!(use_fex_hooks(true, true, Some("fex")));
        assert!(use_fex_hooks(true, true, None));
        assert!(!use_fex_hooks(true, true, Some("CrossArch")));
        assert!(!use_fex_hooks(true, false, None));
        assert!(!use_fex_hooks(false, true, Some("fex")));
    }

    fn target(base: usize, bytes: &[u8], operand: usize) -> usize {
        let disp = i32::from_le_bytes(bytes[operand..operand + 4].try_into().unwrap());
        (base + operand + 4)
            .checked_add_signed(disp as isize)
            .unwrap()
    }

    fn verify(bytes: [u8; 16], original_operand: usize, jump: usize) {
        for slot in [ENTRY - 0x1_0008, ENTRY + 0x2_0000] {
            let patch = ThunkPatch::prepare(ENTRY, bytes, slot).unwrap();
            let mut installed = bytes;
            let word = &mut installed[patch.word_offset..patch.word_offset + 8];
            assert_eq!(word, patch.expected.to_le_bytes());
            word.copy_from_slice(&patch.replacement.to_le_bytes());

            assert_eq!(&installed[..jump], &bytes[..jump]);
            assert_eq!(&installed[jump..jump + 2], &[0xff, 0x25]);
            assert_eq!(target(ENTRY, &installed, jump + 2), slot + ENTRY_SIZE);
            assert_eq!(&installed[jump + 6..], &bytes[jump + 6..]);
            assert_eq!(
                &patch.trampoline[..original_operand],
                &bytes[..original_operand]
            );
            assert_eq!(
                target(slot, &patch.trampoline, original_operand),
                target(ENTRY, &bytes, original_operand)
            );
        }
    }

    #[test]
    fn preserves_wine_arm64ec_transition_and_redirects_only_the_tail_jump() {
        verify(WINE, 10, 9);
    }

    #[test]
    fn preserves_kernel32_and_sdl_live_dispatch_slots() {
        let mut kernel = [0; 16];
        kernel[..6].copy_from_slice(&[0xff, 0x25, 0xfa, 0x23, 0x02, 0]);
        verify(kernel, 2, 0);
        let mut sdl = [0xcc; 16];
        sdl[..7].copy_from_slice(&[0x48, 0xff, 0x25, 0xc9, 0xcc, 0x23, 0]);
        verify(sdl, 3, 1);
    }

    #[test]
    fn rejects_inline_pointers_and_unrecognized_indirect_jump_padding() {
        let mut kernel = [0; 16];
        kernel[..2].copy_from_slice(&[0xff, 0x25]);
        for offset in [-13_i32, -6, 0, 2] {
            kernel[2..6].copy_from_slice(&offset.to_le_bytes());
            assert!(ThunkPatch::prepare(ENTRY, kernel, ENTRY - 64).is_err());
        }
        kernel[2..6].copy_from_slice(&1024_i32.to_le_bytes());
        kernel[6] = 0x90;
        assert!(ThunkPatch::prepare(ENTRY, kernel, ENTRY - 64).is_err());
        let mut sdl = [0xcc; 16];
        sdl[..8].copy_from_slice(&[0x48, 0xff, 0x25, 0xc9, 0xcc, 0x23, 0, 0x90]);
        assert!(ThunkPatch::prepare(ENTRY, sdl, ENTRY - 64).is_err());
    }

    #[test]
    fn rejects_unknown_entries_missing_padding_and_unsafe_addresses() {
        for index in [0, 3, 8, 9, 14] {
            let mut other = WINE;
            other[index] = 0x90;
            assert!(ThunkPatch::prepare(ENTRY, other, ENTRY - 64).is_err());
        }
        assert!(ThunkPatch::prepare(ENTRY + 1, WINE, ENTRY - 64).is_err());
        assert!(ThunkPatch::prepare(ENTRY, WINE, ENTRY - 63).is_err());
        assert!(ThunkPatch::prepare(ENTRY, WINE, ENTRY + 0x8000_0000).is_err());
        assert!(ThunkPatch::prepare(ENTRY, WINE, ENTRY - 0x8000_0100).is_err());
    }
}
