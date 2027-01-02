static OPTIONS_INIT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

#[cfg(any(miri, target_arch = "wasm32"))]
fn get_env_var_stack(_name: &str, _buf: &mut [u8]) -> Option<usize> {
    // Miri cannot execute the platform environment-variable FFI used below,
    // and wasm32 has no process environment. Treating configuration as absent
    // preserves the allocator's documented defaults; callers on wasm32 use
    // `mnemosyne::configure` for explicit runtime settings.
    None
}

#[cfg(all(windows, not(miri)))]
fn get_env_var_stack(name: &str, buf: &mut [u8]) -> Option<usize> {
    unsafe extern "system" {
        fn GetEnvironmentVariableA(lpName: *const u8, lpBuffer: *mut u8, nSize: u32) -> u32;
    }

    let mut name_buf = [0u8; 64];
    if name.len() >= name_buf.len() {
        return None;
    }
    name_buf[..name.len()].copy_from_slice(name.as_bytes());
    name_buf[name.len()] = 0;

    // SAFETY: `name_buf` is a stack array holding the NUL-terminated variable
    // name (length bounded above by the `name.len() >= name_buf.len()` guard),
    // and `buf` is a caller-owned writable slice of exactly `buf.len()` bytes;
    // `nSize` is passed as that length, so the OS never writes out of bounds.
    let res =
        unsafe { GetEnvironmentVariableA(name_buf.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };

    if res == 0 || res >= buf.len() as u32 {
        None
    } else {
        Some(res as usize)
    }
}

#[cfg(all(not(windows), not(target_arch = "wasm32"), not(miri)))]
fn get_env_var_stack(name: &str, buf: &mut [u8]) -> Option<usize> {
    unsafe extern "C" {
        fn getenv(name: *const u8) -> *mut u8;
    }

    let mut name_buf = [0u8; 64];
    if name.len() >= name_buf.len() {
        return None;
    }
    name_buf[..name.len()].copy_from_slice(name.as_bytes());
    name_buf[name.len()] = 0;

    // SAFETY: `name_buf` is a stack array holding the NUL-terminated variable
    // name (bounded by the `name.len() >= name_buf.len()` guard above), the
    // only contract `getenv` imposes on its argument.
    let ptr = unsafe { getenv(name_buf.as_ptr()) };
    if ptr.is_null() {
        return None;
    }

    let mut len = 0;
    // SAFETY: `getenv` returned a non-null pointer to the libc-owned,
    // NUL-terminated value string. `*ptr.add(len)` is read in-bounds because the
    // scan stops at the first NUL byte; the additional `len < buf.len()` bound
    // caps the copy at the destination capacity, so neither the source read nor
    // the `buf[len]` write goes out of range.
    unsafe {
        while *ptr.add(len) != 0 && len < buf.len() {
            buf[len] = *ptr.add(len);
            len += 1;
        }
    }
    if len == buf.len() { None } else { Some(len) }
}

fn parse_env_usize(name: &str) -> Option<usize> {
    let mut buf = [0u8; 32];
    let len = get_env_var_stack(name, &mut buf)?;
    let s = core::str::from_utf8(&buf[..len]).ok()?;
    s.trim().parse::<usize>().ok()
}

fn parse_env_bool(name: &str) -> Option<bool> {
    let mut buf = [0u8; 32];
    let len = get_env_var_stack(name, &mut buf)?;
    let s = core::str::from_utf8(&buf[..len]).ok()?.trim();
    if s.eq_ignore_ascii_case("true") || s == "1" {
        Some(true)
    } else if s.eq_ignore_ascii_case("false") || s == "0" {
        Some(false)
    } else {
        None
    }
}

/// Initializes tuning options from the environment once, if not already
/// done.
///
/// Cheap enough for the allocation path: the common case is a single
/// acquire load of the init flag, with the environment parse happening
/// only on the first call.
#[inline(always)]
pub fn ensure_options_initialized() {
    if !OPTIONS_INIT.load(core::sync::atomic::Ordering::Acquire) {
        init_options_from_env();
    }
}

#[cold]
#[inline(never)]
fn init_options_from_env() {
    if OPTIONS_INIT.swap(true, core::sync::atomic::Ordering::Acquire) {
        return;
    }

    if let Some(parsed) = parse_env_usize("MNEMOSYNE_MAX_RETAINED_SEGMENTS") {
        let clamped = core::cmp::min(
            parsed,
            mnemosyne_core::constants::MAX_RETAINED_SEGMENTS_LIMIT,
        );
        mnemosyne_core::options::MAX_RETAINED_SEGMENTS
            .store(clamped, core::sync::atomic::Ordering::Release);
    }

    if let Some(parsed) = parse_env_bool("MNEMOSYNE_ENABLE_HUGEPAGE_HINT") {
        mnemosyne_core::options::ENABLE_HUGEPAGE_HINT
            .store(parsed, core::sync::atomic::Ordering::Release);
        if !parsed {
            mnemosyne_core::options::store_allow_thp(mnemosyne_core::ThpMode::Never);
        }
    }

    if let Some(mode) = parse_env_thp_mode("MNEMOSYNE_ALLOW_THP") {
        mnemosyne_core::options::store_allow_thp(mode);
    }

    if let Some(parsed) = parse_env_usize("MNEMOSYNE_MINIMAL_PURGE_SIZE") {
        mnemosyne_core::options::store_minimal_purge_size(parsed);
    }

    if let Some(parsed) = parse_env_bool("MNEMOSYNE_ALLOW_LARGE_OS_PAGES") {
        mnemosyne_core::options::store_allow_large_os_pages(parsed);
    }

    if let Some(parsed) = parse_env_usize("MNEMOSYNE_RESERVE_HUGE_OS_PAGES") {
        mnemosyne_core::options::store_reserve_huge_os_pages(parsed);
    }

    if let Some(parsed) = parse_env_usize("MNEMOSYNE_DECAY_WARM_SEGMENTS") {
        mnemosyne_core::options::store_decay_warm_segments(parsed);
    }

    if let Some(parsed) = parse_env_bool("MNEMOSYNE_RESERVATION_ARENA") {
        mnemosyne_core::options::store_use_reservation_arena(parsed);
    }

    if let Some(parsed) = parse_env_bool("MNEMOSYNE_BIN_STATS") {
        mnemosyne_core::options::store_bin_stats_enabled(parsed);
    }

    #[cfg(all(unix, not(miri)))]
    mnemosyne_decay::register_fork_handlers();

    if let Some(parsed) = parse_env_usize("MNEMOSYNE_PURGE_CADENCE_MS") {
        mnemosyne_core::options::store_purge_cadence(core::time::Duration::from_millis(
            parsed as u64,
        ));
        if parsed > 0 {
            mnemosyne_decay::init_decay_engine();
        }
    }

    if let Some(true) = parse_env_bool("MNEMOSYNE_PROF") {
        let interval = parse_env_usize("MNEMOSYNE_PROF_SAMPLE_INTERVAL").unwrap_or(512 * 1024);
        mnemosyne_prof::enable_profiling(mnemosyne_core::SampleInterval::new(interval));
    }

    if let Some(true) = parse_env_bool("MNEMOSYNE_LEAK_DETECTOR") {
        mnemosyne_prof::enable_leak_detector();
    }
}

fn parse_env_thp_mode(name: &str) -> Option<mnemosyne_core::ThpMode> {
    let mut buf = [0u8; 32];
    let len = get_env_var_stack(name, &mut buf)?;
    let s = core::str::from_utf8(&buf[..len]).ok()?.trim();
    if s == "0" || s.eq_ignore_ascii_case("never") {
        Some(mnemosyne_core::ThpMode::Never)
    } else if s == "1" || s.eq_ignore_ascii_case("always") {
        Some(mnemosyne_core::ThpMode::Always)
    } else if s == "2" || s.eq_ignore_ascii_case("auto") {
        Some(mnemosyne_core::ThpMode::Auto)
    } else {
        None
    }
}

/// Resets the options flag and every tuning value to its default, and the
/// profiler with them.
///
/// The one body behind the test hook: [`crate::test_hooks`] with the
/// `test-hooks` feature, and the deprecated `internal` path until Mnemosyne
/// 0.16.0. Reaching for it outside a test means resetting global tuning under
/// a running allocator, including re-arming environment parsing.
pub(crate) fn reset_options_state() {
    OPTIONS_INIT.store(false, core::sync::atomic::Ordering::Release);
    mnemosyne_core::options::MAX_RETAINED_SEGMENTS.store(
        mnemosyne_core::constants::MAX_RETAINED_SEGMENTS_LIMIT,
        core::sync::atomic::Ordering::Release,
    );
    mnemosyne_core::options::store_allow_thp(mnemosyne_core::ThpMode::Auto);
    mnemosyne_core::options::store_minimal_purge_size(0);
    mnemosyne_core::options::store_allow_large_os_pages(false);
    mnemosyne_core::options::store_reserve_huge_os_pages(0);
    mnemosyne_core::options::store_decay_warm_segments(0);
    mnemosyne_core::options::store_use_reservation_arena(
        mnemosyne_core::options::MnemosyneOptions::default().use_reservation_arena,
    );
    mnemosyne_core::options::store_bin_stats_enabled(true);
    mnemosyne_core::options::store_purge_cadence(core::time::Duration::ZERO);
    reset_profiler();
}

#[cfg(feature = "test-hooks")]
#[inline]
fn reset_profiler() {
    mnemosyne_prof::test_hooks::reset_profiler_for_testing();
}

#[cfg(not(feature = "test-hooks"))]
#[inline]
#[expect(
    deprecated,
    reason = "the ungated options reset needs the ungated profiler reset until Mnemosyne 0.16.0 removes both"
)]
fn reset_profiler() {
    mnemosyne_prof::reset_profiler_for_testing();
}

/// Marks options as initialized, so later environment parsing cannot overwrite
/// values the caller set itself.
///
/// The seam behind `mnemosyne::configure`: that entry point writes the options
/// a program asked for, then calls this so a first allocation does not re-read
/// the environment over them. Exported through [`crate::internal`] because it
/// is that cross-crate seam rather than something a consumer calls directly.
#[doc(hidden)]
pub fn mark_options_initialized() {
    OPTIONS_INIT.store(true, core::sync::atomic::Ordering::Release);
}
