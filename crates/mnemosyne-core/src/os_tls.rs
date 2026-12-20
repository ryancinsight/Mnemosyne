//! Platform-native OS thread-local-storage (TLS) slot access.
//!
//! The single home for the raw OS-TLS FFI: `TlsAlloc` / `TlsGetValue` /
//! `TlsSetValue` on Windows and `pthread_key_create` / `pthread_getspecific` /
//! `pthread_setspecific` on Unix (stubbed on other targets), plus the Windows x86-64 Thread Environment
//! Block (TEB) fast path that reads and writes a slot inline through `gs:`.
//!
//! Both TLS consumers in the workspace depend on this module rather than
//! re-declaring the FFI: `mnemosyne-local`'s native providers and
//! `mnemosyne-prof`'s profiler-state slot. The module carries no policy or
//! feature gates of its own — a caller applies its own `cfg` to its call sites
//! — so the two crates cannot drift into two implementations of the same
//! `unsafe` surface.
//!
//! # Failure policy (single source of truth)
//!
//! A failed OS-slot write is fatal: [`write_value`] and Windows-only `write_teb_slot`
//! route to [`crate::abort::abort_on_corruption`] (abort under `std`, panic
//! otherwise). This adopts `mnemosyne-local`'s original policy over
//! `mnemosyne-prof`'s silent ignore, because a dropped write leaves the slot
//! empty and the next read re-initializes it — quietly publishing a second
//! thread-local object over the first. For the same reason the TEB write keeps
//! `local`'s null-expansion-array fallback to the OS setter instead of
//! `prof`'s silent drop.

use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

/// Process-wide OS TLS slot index widened to hold any platform key losslessly.
pub type OsTlsKey = usize;

/// Atomic storage for a lazily initialized [`OsTlsKey`].
pub type AtomicOsTlsKey = AtomicUsize;

/// Sentinel meaning "no OS TLS key allocated yet".
pub const NO_KEY: OsTlsKey = OsTlsKey::MAX;

#[cfg(unix)]
const _: () = assert!(
    core::mem::size_of::<libc::pthread_key_t>() <= core::mem::size_of::<OsTlsKey>(),
    "libc::pthread_key_t must fit losslessly in OsTlsKey"
);

/// Returns this process's OS TLS key, allocating it once on first use.
///
/// `atomic_key` holds the slot index and is the publish point: the first
/// caller allocates a key and wins a `compare_exchange`; a loser frees the key
/// it just allocated and adopts the winner's. `None` means key allocation
/// failed.
///
/// The atomic publishes an immutable slot index only — it protects no Rust
/// memory — so the relaxed load is sufficient. The publish CAS takes the
/// stronger of the two former orderings (`AcqRel`/`Acquire`): the path is cold
/// and acquiring the winner's index on the loser branch costs nothing.
#[inline(always)]
pub fn get_or_init_key(atomic_key: &AtomicOsTlsKey) -> Option<OsTlsKey> {
    let key = atomic_key.load(Ordering::Relaxed);
    if key == NO_KEY {
        return init_key(atomic_key);
    }
    Some(key)
}

/// Publishes `key` into `atomic_key`, freeing it if another caller won.
///
/// SSOT for the publish-or-free `compare_exchange` shared by both the Windows
/// and Unix allocation branches; only `free_fn` differs.
#[cfg(any(windows, unix))]
#[inline(always)]
fn publish_key(
    atomic_key: &AtomicOsTlsKey,
    key: OsTlsKey,
    free_fn: impl FnOnce(),
) -> Option<OsTlsKey> {
    match atomic_key.compare_exchange(NO_KEY, key, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => Some(key),
        Err(existing) => {
            free_fn();
            (existing != NO_KEY).then_some(existing)
        }
    }
}

/// Allocates an OS TLS key and publishes it through `atomic_key`.
#[cold]
#[inline(never)]
fn init_key(atomic_key: &AtomicOsTlsKey) -> Option<OsTlsKey> {
    #[cfg(windows)]
    {
        const TLS_OUT_OF_INDEXES: u32 = u32::MAX;
        unsafe extern "system" {
            fn TlsAlloc() -> u32;
            fn TlsFree(dwTlsIndex: u32) -> i32;
        }
        // SAFETY: `TlsAlloc` takes no caller-supplied pointers; `TlsFree` is
        // called at most once with the key returned by `TlsAlloc` on the
        // CAS-loser path or if the key cannot be represented.
        unsafe {
            let raw = TlsAlloc();
            if raw == TLS_OUT_OF_INDEXES {
                return None;
            }
            let Ok(key) = usize::try_from(raw) else {
                let _ = TlsFree(raw);
                return None;
            };
            if key == NO_KEY {
                let _ = TlsFree(raw);
                return None;
            }
            publish_key(atomic_key, key, || {
                let _ = TlsFree(raw);
            })
        }
    }
    #[cfg(unix)]
    {
        let mut raw: libc::pthread_key_t = 0;
        // SAFETY: `pthread_key_create` receives a valid `&mut raw` out-param
        // matching `libc::pthread_key_t` and a `None` destructor; `raw` is
        // deleted at most once if unusable or on the CAS-loser path.
        unsafe {
            if libc::pthread_key_create(&mut raw, None) != 0 {
                return None;
            }
            let Ok(key) = usize::try_from(raw) else {
                let _ = libc::pthread_key_delete(raw);
                return None;
            };
            if key == NO_KEY {
                let _ = libc::pthread_key_delete(raw);
                return None;
            }
            publish_key(atomic_key, key, || {
                let _ = libc::pthread_key_delete(raw);
            })
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = atomic_key;
        None
    }
}

/// Reads the value stored in this thread's OS TLS slot `key`.
///
/// Returns null for an unset or out-of-range slot, which the OS setter/getter
/// contract permits.
#[inline(always)]
pub fn read_value(key: OsTlsKey) -> *mut c_void {
    #[cfg(windows)]
    {
        let Ok(raw) = u32::try_from(key) else {
            return core::ptr::null_mut();
        };
        unsafe extern "system" {
            fn TlsGetValue(dwTlsIndex: u32) -> *mut c_void;
        }
        // SAFETY: `key` originates from `get_or_init_key`, i.e. a successful
        // `TlsAlloc`, so `raw` names a live slot; the getter reads this
        // thread's own slot and never dereferences the stored pointer.
        unsafe { TlsGetValue(raw) }
    }
    #[cfg(unix)]
    {
        let Ok(raw) = libc::pthread_key_t::try_from(key) else {
            return core::ptr::null_mut();
        };
        // SAFETY: `key` originates from `get_or_init_key`, i.e. a successful
        // `pthread_key_create`, so `raw` names a live slot matching
        // `libc::pthread_key_t`.
        unsafe { libc::pthread_getspecific(raw) }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = key;
        core::ptr::null_mut()
    }
}

/// Stores `value` in this thread's OS TLS slot `key`.
///
/// Aborts the process if the OS rejects the write (see the module-level
/// failure-policy note); `value` is an opaque pointer the slot merely holds
/// and is never dereferenced here. `key` must be a valid OS TLS slot index as
/// returned by [`get_or_init_key`].
///
/// The pointer is forwarded to the private FFI helper rather than issued to
/// the platform call directly, so this public signature stays free of
/// `clippy::not_unsafe_ptr_arg_deref` (a false positive here: the slot stores
/// the pointer and never dereferences it).
#[inline(always)]
pub fn write_value(key: OsTlsKey, value: *mut c_void) {
    write_value_ffi(key, value);
}

/// Private FFI body of [`write_value`].
///
/// Non-public so the raw-pointer-taking platform call lives outside the
/// public API surface the deref lint inspects.
#[inline(always)]
fn write_value_ffi(key: OsTlsKey, value: *mut c_void) {
    #[cfg(windows)]
    {
        let Ok(raw) = u32::try_from(key) else {
            crate::abort::abort_on_corruption("OS TLS slot key out of platform range");
        };
        unsafe extern "system" {
            fn TlsSetValue(dwTlsIndex: u32, lpTlsValue: *mut c_void) -> i32;
        }
        // SAFETY: `key` is a live slot from `get_or_init_key` (caller contract);
        // the setter stores the opaque `value` without dereferencing it.
        unsafe {
            if TlsSetValue(raw, value) == 0 {
                crate::abort::abort_on_corruption("OS TLS slot write failed (TlsSetValue)");
            }
        }
    }
    #[cfg(unix)]
    {
        let Ok(raw) = libc::pthread_key_t::try_from(key) else {
            crate::abort::abort_on_corruption("OS TLS slot key out of platform range");
        };
        // SAFETY: `key` is a live slot from `get_or_init_key` (caller contract);
        // the setter stores the opaque `value` without dereferencing it.
        unsafe {
            if libc::pthread_setspecific(raw, value) != 0 {
                crate::abort::abort_on_corruption("OS TLS slot write failed (pthread_setspecific)");
            }
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (key, value);
        crate::abort::abort_on_corruption("OS TLS unsupported on this target");
    }
}

/// Reads the Thread Environment Block (TEB) self-pointer from `gs:[0x30]`.
///
/// # Safety
/// Only valid on Windows x86-64 outside Miri.
#[cfg(all(windows, target_arch = "x86_64", not(miri)))]
#[inline(always)]
unsafe fn read_teb_self() -> *mut u8 {
    let teb: *mut u8;
    // SAFETY: `gs:[0x30]` is the TEB `Self` pointer in the well-known Windows
    // x86-64 TEB layout; a single aligned read, no write.
    unsafe {
        core::arch::asm!(
            "mov {}, gs:[0x30]",
            out(reg) teb,
            options(nostack, preserves_flags, readonly)
        );
    }
    teb
}

/// Returns the TEB expansion-slot array pointer, or null if not yet allocated.
///
/// # Safety
/// Only valid on Windows x86-64 outside Miri.
#[cfg(all(windows, target_arch = "x86_64", not(miri)))]
#[inline(always)]
unsafe fn teb_expansion_slots() -> *mut *mut c_void {
    // SAFETY: `read_teb_self` yields this thread's TEB; the expansion-slot
    // pointer sits at TEB+0x1780 in the well-known x86-64 layout.
    unsafe { *(read_teb_self().add(0x1780) as *mut *mut *mut c_void) }
}

/// Reads this thread's TEB TLS slot `index` (Windows x86-64 fast path).
///
/// For `index < 64` uses the inline `TlsSlots` array at `gs:[0x1480]`; for
/// larger indices uses the expansion-slot array at `gs:[0x30] + 0x1780`.
///
/// # Safety
/// `index` must be a key returned by `TlsAlloc`.
#[cfg(all(windows, target_arch = "x86_64", not(miri)))]
#[inline(always)]
pub unsafe fn read_teb_slot(index: OsTlsKey) -> *mut c_void {
    // SAFETY: `index` is a valid `TlsAlloc`-allocated key (caller contract); the
    // inline array (GS+0x1480) and the expansion pointer (GS+0x1780) are within
    // the well-known x86-64 TEB layout. The inline-asm reads only.
    unsafe {
        if index < 64 {
            let val: *mut c_void;
            core::arch::asm!(
                "mov {}, gs:[0x1480 + {} * 8]",
                out(reg) val,
                in(reg) index,
                options(nostack, preserves_flags, readonly)
            );
            val
        } else {
            let expansion_slots = teb_expansion_slots();
            if expansion_slots.is_null() {
                core::ptr::null_mut()
            } else {
                *expansion_slots.add(index - 64)
            }
        }
    }
}

/// Writes this thread's TEB TLS slot `index` (Windows x86-64 fast path).
///
/// Resolves the slot the same way [`read_teb_slot`] does; when the expansion
/// array has not been allocated yet it falls back to [`write_value`] so a write
/// to a high-numbered slot is never silently dropped.
///
/// # Safety
/// `index` must be a key returned by `TlsAlloc`.
#[cfg(all(windows, target_arch = "x86_64", not(miri)))]
#[inline(always)]
pub unsafe fn write_teb_slot(index: OsTlsKey, value: *mut c_void) {
    // SAFETY: as `read_teb_slot`; the store is a single aligned write to this
    // thread's own slot in the well-known x86-64 TEB layout.
    unsafe {
        if index < 64 {
            core::arch::asm!(
                "mov gs:[0x1480 + {} * 8], {}",
                in(reg) index,
                in(reg) value,
                options(nostack, preserves_flags)
            );
        } else {
            let expansion_slots = teb_expansion_slots();
            if expansion_slots.is_null() {
                write_value(index, value);
            } else {
                *expansion_slots.add(index - 64) = value;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_tls_key_abi_width_and_roundtrip() {
        #[cfg(unix)]
        assert!(core::mem::size_of::<libc::pthread_key_t>() <= core::mem::size_of::<OsTlsKey>());

        #[cfg(all(any(unix, windows), not(miri)))]
        {
            static TEST_KEY: AtomicOsTlsKey = AtomicOsTlsKey::new(NO_KEY);
            let key = get_or_init_key(&TEST_KEY).expect("OS TLS key allocation must succeed");
            assert_ne!(key, NO_KEY);
            let mut sentinel = 0x5A5A_usize;
            let ptr = (&raw mut sentinel).cast::<c_void>();
            write_value(key, ptr);
            assert_eq!(read_value(key), ptr);
            write_value(key, core::ptr::null_mut());
            assert!(read_value(key).is_null());
        }
    }
}
