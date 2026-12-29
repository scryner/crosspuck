# crosspuck-driver

Production guest-side `hid.dll` crate for CrossPuck.

This crate owns the Windows DLL boundary: `DllMain`, hook installation, Win32 ABI buffers, handles, and error mapping. Protocol transport, host bridge runtime, virtual HID identity/profile calculations, and byte-preserving HID I/O routing live in `crosspuck-core::guest_driver`.

In `steam.exe`, a process-lifetime worker retries host discovery independently of
Steam's HID calls. Once identity and input-channel attachment are ready, a device
generation advances the hooked `SDL_hid_device_change_count`, causing SDL to
rescan. Connection loss advances the generation again. This allows CrossPuck to
start or restart after Steam without reopening controller settings. HID calls
only request a retry and inspect current state; connection attempts and teardown
belong to the single connection worker.

SDL enumeration results are copied into driver-owned lists, including native
entries, and released by the matching free hook. Repeated discovery therefore
does not leak synthetic lists or mix SDL and Rust allocation ownership.

## CrossOver translation engines

Use the same x64 DLL for FEX, CrossArch and Rosetta 2. The attach worker checks
for Wine and its loaded `xtajit64.dll`. CrossOver Preview uses that module name
for both ARM64 engines. An explicit `CX_X86_EMULATOR=crossarch` selects the
normal MinHook path, as does x86 Wine under Rosetta 2. These two engines
enable the prepared hooks in one MinHook batch. Only `steam.exe` installs
hooks and starts the bridge. Helpers keep native HID forwarding and never
load SDL on behalf of CrossPuck.

Under FEX, suspending Steam's other threads during hook installation can crash
the DXGI worker. The FEX path uses MinHook's nearby buffer allocator and
redirects one jump in a recognized Wine or SDL3 entry with an aligned atomic
update. The original call keeps Wine's ARM64EC transition or SDL's live
dispatch table. Unknown layouts are left untouched. The worker resolves
all required Win32 exports and prepares their trampolines before changing
code. FEX rolls back earlier writes on failure and checks that each entry
still contains CrossPuck's jump before restoring it. The runtime becomes
available only after successful activation.

SetupAPI is loaded from the system directory. The optional SDL3 lookup
uses the application and system directories. If a required SDL operation
cannot be prepared, the entire SDL group stays inactive and Win32 HID
remains available. The log includes the reason and `sdl_hooks=0`.

## Build

Build the target DLL with:

```sh
cargo build -p crosspuck-driver --release --target x86_64-pc-windows-gnu
```

The output DLL path is:

```text
target/x86_64-pc-windows-gnu/release/hid.dll
```

`x86_64-pc-windows-msvc` is also supported for type checking and Windows-native
builds, but it requires MSVC `link.exe`. On macOS/CrossOver development
machines, the GNU target is the practical local release build target.

CrossOver smoke-test procedure and helper scripts are documented in:

- [`docs/crossover-smoke.md`](docs/crossover-smoke.md)
- [`docs/crossover-smoke-ko.md`](docs/crossover-smoke-ko.md)
