//! The thread-local cache selector macro and its per-backend
//! instantiations.

/// Helper macro to generate zero-cost backend-specific thread-local cache pools.
#[macro_export]
macro_rules! impl_local_allocator_selector {
    ($backend:ty) => {
        const _: () = {
            macro_rules! __define_tls_slot {
                ($slot_access:ident, $selected_tls:ident, $slot:ident, $cached:ident, $exit_guard:ident, $quick:ident, $os_key:ident) => {
                    // Under nightly `nightly_tls`, declare the slot with #[thread_local].
                    #[cfg(nightly_tls_active)]
                    #[thread_local]
                    static $slot: $crate::LocalAllocatorSlot<$backend> =
                        $crate::LocalAllocatorSlot::new();

                    // Under stable or non-nightly_tls, declare the slot via std::thread_local!.
                    #[cfg(not(nightly_tls_active))]
                    std::thread_local! {
                        static $slot: $crate::LocalAllocatorSlot<$backend> = const {
                            $crate::LocalAllocatorSlot::new()
                        };
                    }

                    // Expose the slot access cells/guards needed by our TLS strategies.
                    std::thread_local! {
                        static $cached: core::cell::Cell<*mut core::ffi::c_void> = const {
                            core::cell::Cell::new(core::ptr::null_mut())
                        };

                        #[cfg(nightly_tls_active)]
                        static $exit_guard: $crate::ThreadExitReclaim<$backend> = const {
                            $crate::ThreadExitReclaim::new()
                        };
                    }

                    #[cfg(nightly_tls_active)]
                    #[thread_local]
                    static mut $quick: *mut core::ffi::c_void = core::ptr::null_mut();

                    static $os_key: mnemosyne_core::os_tls::AtomicOsTlsKey =
                        mnemosyne_core::os_tls::AtomicOsTlsKey::new(mnemosyne_core::os_tls::NO_KEY);

                    struct $slot_access;
                    impl $crate::tls::TlsSlotAccess<$backend> for $slot_access {
                        #[inline(always)]
                        fn get_slot_standard<R>(
                            f: impl FnOnce(&$crate::LocalAllocatorSlot<$backend>) -> R,
                        ) -> R {
                            #[cfg(nightly_tls_active)]
                            {
                                // In nightly `nightly_tls`, get_slot_standard falls back to the static reference.
                                f(&$slot)
                            }
                            #[cfg(not(nightly_tls_active))]
                            {
                                $slot.with(f)
                            }
                        }

                        #[inline(always)]
                        fn try_get_slot_standard<R>(
                            f: impl FnOnce(&$crate::LocalAllocatorSlot<$backend>) -> R,
                        ) -> Option<R> {
                            #[cfg(nightly_tls_active)]
                            {
                                if $slot.is_torn_down() {
                                    None
                                } else {
                                    Some(f(&$slot))
                                }
                            }
                            #[cfg(not(nightly_tls_active))]
                            {
                                $slot.try_with(f).ok()
                            }
                        }

                        #[inline(always)]
                        fn get_cached_cell<R>(
                            f: impl FnOnce(&core::cell::Cell<*mut core::ffi::c_void>) -> R,
                        ) -> R {
                            $cached.with(f)
                        }

                        #[inline(always)]
                        fn clear_cached_cell() {
                            let _ = $cached.try_with(|cell| cell.set(core::ptr::null_mut()));
                        }

                        #[inline(always)]
                        fn arm_thread_exit(slot: &$crate::LocalAllocatorSlot<$backend>) {
                            #[cfg(nightly_tls_active)]
                            {
                                fn clear_quick() {
                                    $slot_access::set_quick_allocator_ptr(core::ptr::null_mut());
                                }
                                $crate::arm_thread_exit_clearing(slot, &$exit_guard, clear_quick);
                            }
                            #[cfg(not(nightly_tls_active))]
                            {
                                // No-op for stable path: LocalAllocatorSlot is registered automatically by standard thread_local!.
                                let _ = slot;
                            }
                        }

                        #[inline(always)]
                        fn get_os_tls_key() -> &'static mnemosyne_core::os_tls::AtomicOsTlsKey {
                            &$os_key
                        }

                        #[cfg(nightly_tls_active)]
                        #[inline(always)]
                        fn get_slot_nightly<R>(
                            f: impl FnOnce(&$crate::LocalAllocatorSlot<$backend>) -> R,
                        ) -> R {
                            f(&$slot)
                        }

                        #[cfg(nightly_tls_active)]
                        #[inline(always)]
                        fn get_quick_allocator_ptr() -> *mut core::ffi::c_void {
                            // SAFETY: `$quick` is `#[thread_local]`, so this
                            // reads the calling thread's own instance and no other thread
                            // can observe or race it. The read copies a pointer value and
                            // creates no reference, so it cannot alias a live borrow.
                            unsafe { $quick }
                        }

                        #[cfg(nightly_tls_active)]
                        #[inline(always)]
                        fn set_quick_allocator_ptr(ptr: *mut core::ffi::c_void) {
                            // SAFETY: as above -- a `#[thread_local]` static written by
                            // its owning thread. The write stores a pointer value and
                            // takes no reference, so no borrow of the static is live
                            // across it.
                            unsafe {
                                $quick = ptr;
                            }
                        }
                    }

                    // Statically select the best TLS provider based on compile target and features.
                    // The four branches below are mutually exclusive and exhaustive.
                    #[cfg(all(nightly_tls_active, not(miri)))]
                    type $selected_tls = $crate::tls::NightlyTls<$backend, $slot_access>;

                    #[cfg(any(
                        miri,
                        all(not(nightly_tls_active), feature = "std_tls")
                    ))]
                    type $selected_tls = $crate::tls::CachedCellTls<$backend, $slot_access>;

                    #[cfg(all(
                        not(nightly_tls_active),
                        not(feature = "std_tls"),
                        all(windows, target_arch = "x86_64"),
                        not(miri)
                    ))]
                    type $selected_tls = $crate::tls::AsmTls<$backend, $slot_access>;

                    #[cfg(all(
                        not(miri),
                        not(nightly_tls_active),
                        not(feature = "std_tls"),
                        not(all(windows, target_arch = "x86_64"))
                    ))]
                    type $selected_tls = $crate::tls::NativeOsTls<$backend, $slot_access>;
                };
            }

            macro_rules! __impl_policy_slot_selection {
                ($policy:ty, $selected_tls:ty) => {
                    impl $crate::selector_traits::PolicySlotSelection<$backend> for $policy {
                        #[inline(always)]
                        fn with_allocator<R>(
                            f: impl FnOnce(&mut $crate::ThreadAllocator<$backend>) -> R,
                        ) -> Option<R> {
                            <$selected_tls as $crate::tls::TlsProvider<$backend>>::with_allocator(f)
                        }

                        #[inline(always)]
                        unsafe fn with_allocator_unguarded<R>(
                            f: impl FnOnce(&mut $crate::ThreadAllocator<$backend>) -> R,
                        ) -> Option<R> {
                            // SAFETY: forwarded unchanged from this method's own
                            // `unsafe` contract -- the caller guarantees `f` does not
                            // re-enter this policy's slot, which is the obligation the
                            // unarmed re-entrancy gate leaves to it.
                            unsafe {
                                <$selected_tls as $crate::tls::TlsProvider<$backend>>::with_allocator_unguarded(f)
                            }
                        }

                        #[inline(always)]
                        fn get_allocator_ptr() -> *mut core::ffi::c_void {
                            $crate::internal::ensure_options_initialized();
                            <$selected_tls as $crate::tls::TlsProvider<$backend>>::get_allocator_ptr()
                        }

                        #[inline(always)]
                        fn get_allocator_ptr_raw() -> *mut core::ffi::c_void {
                            <$selected_tls as $crate::tls::TlsProvider<$backend>>::get_allocator_ptr_raw()
                        }
                    }
                };
            }

            __define_tls_slot!(
                SlotAccess,
                SelectedTls,
                ALLOCATOR_SLOT,
                CACHED_SLOT_PTR,
                ALLOCATOR_EXIT_GUARD,
                QUICK_ALLOCATOR_PTR,
                OS_TLS_KEY
            );

            // Isolate TLS caches by `(ENABLE_FREE_LIST_ENCRYPTION, RANDOMIZE_ALLOCATION)`:
            // - `(false, false)` (`StandardPolicy`) -> `SelectedTls`
            // - `(false, true)` (`SecurePolicy`) -> `RandomizedSelectedTls`
            // - `(true, true)` (`HardenedPolicy`) -> `EncryptedSelectedTls`
            // Keeping `SecurePolicy` separate from `StandardPolicy` ensures
            // interleaving them on one thread never shares active-page lists
            // or strips randomization from `SecurePolicy` pages.
            __define_tls_slot!(
                RandomizedSlotAccess,
                RandomizedSelectedTls,
                RANDOMIZED_ALLOCATOR_SLOT,
                RANDOMIZED_CACHED_SLOT_PTR,
                RANDOMIZED_ALLOCATOR_EXIT_GUARD,
                RANDOMIZED_QUICK_ALLOCATOR_PTR,
                RANDOMIZED_OS_TLS_KEY
            );

            __define_tls_slot!(
                EncryptedSlotAccess,
                EncryptedSelectedTls,
                ENCRYPTED_ALLOCATOR_SLOT,
                ENCRYPTED_CACHED_SLOT_PTR,
                ENCRYPTED_ALLOCATOR_EXIT_GUARD,
                ENCRYPTED_QUICK_ALLOCATOR_PTR,
                ENCRYPTED_OS_TLS_KEY
            );

            __impl_policy_slot_selection!(mnemosyne_core::policy::StandardPolicy, SelectedTls);
            __impl_policy_slot_selection!(
                mnemosyne_core::policy::SecurePolicy,
                RandomizedSelectedTls
            );
            __impl_policy_slot_selection!(
                mnemosyne_core::policy::HardenedPolicy,
                EncryptedSelectedTls
            );

            impl $crate::LocalAllocatorSelector<$backend> for $backend {
                #[inline(always)]
                fn with_allocator<R>(
                    f: impl FnOnce(&mut $crate::ThreadAllocator<$backend>) -> R,
                ) -> Option<R> {
                    <SelectedTls as $crate::tls::TlsProvider<$backend>>::with_allocator(f)
                }

                #[inline(always)]
                unsafe fn with_allocator_unguarded<R>(
                    f: impl FnOnce(&mut $crate::ThreadAllocator<$backend>) -> R,
                ) -> Option<R> {
                    // SAFETY: this function is itself `unsafe`, and its contract
                    // is the provider's: `f` must not re-enter the allocator.
                    // The obligation is forwarded to the caller unchanged.
                    unsafe { <SelectedTls as $crate::tls::TlsProvider<$backend>>::with_allocator_unguarded(f) }
                }

                #[inline(always)]
                fn get_allocator_ptr() -> *mut core::ffi::c_void {
                    $crate::internal::ensure_options_initialized();
                    <SelectedTls as $crate::tls::TlsProvider<$backend>>::get_allocator_ptr()
                }

                #[inline(always)]
                fn get_allocator_ptr_raw() -> *mut core::ffi::c_void {
                    <SelectedTls as $crate::tls::TlsProvider<$backend>>::get_allocator_ptr_raw()
                }

                #[inline(always)]
                fn with_allocator_for_policy<P: mnemosyne_core::AllocPolicy, R>(
                    f: impl FnOnce(&mut $crate::ThreadAllocator<$backend>) -> R,
                ) -> Option<R> {
                    if P::ENABLE_FREE_LIST_ENCRYPTION {
                        <EncryptedSelectedTls as $crate::tls::TlsProvider<$backend>>::with_allocator(f)
                    } else if P::RANDOMIZE_ALLOCATION {
                        <RandomizedSelectedTls as $crate::tls::TlsProvider<$backend>>::with_allocator(f)
                    } else {
                        <SelectedTls as $crate::tls::TlsProvider<$backend>>::with_allocator(f)
                    }
                }

                #[inline(always)]
                unsafe fn with_allocator_unguarded_for_policy<P: mnemosyne_core::AllocPolicy, R>(
                    f: impl FnOnce(&mut $crate::ThreadAllocator<$backend>) -> R,
                ) -> Option<R> {
                    if P::ENABLE_FREE_LIST_ENCRYPTION {
                        // SAFETY: this function is itself `unsafe` and carries the
                        // provider's contract -- `f` must not re-enter the
                        // allocator -- which is forwarded unchanged. The branch
                        // only selects which provider owns the thread's cache.
                        unsafe { <EncryptedSelectedTls as $crate::tls::TlsProvider<$backend>>::with_allocator_unguarded(f) }
                    } else if P::RANDOMIZE_ALLOCATION {
                        // SAFETY: as in the encrypted branch above.
                        unsafe { <RandomizedSelectedTls as $crate::tls::TlsProvider<$backend>>::with_allocator_unguarded(f) }
                    } else {
                        // SAFETY: as in the encrypted branch above.
                        unsafe { <SelectedTls as $crate::tls::TlsProvider<$backend>>::with_allocator_unguarded(f) }
                    }
                }

                #[inline(always)]
                fn get_allocator_ptr_for_policy<P: mnemosyne_core::AllocPolicy>() -> *mut core::ffi::c_void {
                    $crate::internal::ensure_options_initialized();
                    if P::ENABLE_FREE_LIST_ENCRYPTION {
                        <EncryptedSelectedTls as $crate::tls::TlsProvider<$backend>>::get_allocator_ptr()
                    } else if P::RANDOMIZE_ALLOCATION {
                        <RandomizedSelectedTls as $crate::tls::TlsProvider<$backend>>::get_allocator_ptr()
                    } else {
                        <SelectedTls as $crate::tls::TlsProvider<$backend>>::get_allocator_ptr()
                    }
                }

                #[inline(always)]
                fn get_allocator_ptr_raw_for_policy<P: mnemosyne_core::AllocPolicy>() -> *mut core::ffi::c_void {
                    if P::ENABLE_FREE_LIST_ENCRYPTION {
                        <EncryptedSelectedTls as $crate::tls::TlsProvider<$backend>>::get_allocator_ptr_raw()
                    } else if P::RANDOMIZE_ALLOCATION {
                        <RandomizedSelectedTls as $crate::tls::TlsProvider<$backend>>::get_allocator_ptr_raw()
                    } else {
                        <SelectedTls as $crate::tls::TlsProvider<$backend>>::get_allocator_ptr_raw()
                    }
                }

                #[inline(always)]
                fn get_allocator_ptr_raw_for_encryption<const ENCRYPTED: bool>() -> *mut core::ffi::c_void {
                    if ENCRYPTED {
                        <EncryptedSelectedTls as $crate::tls::TlsProvider<$backend>>::get_allocator_ptr_raw()
                    } else {
                        <SelectedTls as $crate::tls::TlsProvider<$backend>>::get_allocator_ptr_raw()
                    }
                }
            }
        };
    };
}

impl_local_allocator_selector!(mnemosyne_backend::MemoryBackendWrapper);
#[cfg(feature = "cuda")]
impl_local_allocator_selector!(mnemosyne_backend::CudaUnifiedBackend);
#[cfg(feature = "cuda")]
impl_local_allocator_selector!(mnemosyne_backend::CudaDeviceBackend);
#[cfg(feature = "cuda")]
impl_local_allocator_selector!(mnemosyne_backend::CudaHbmBackend);
#[cfg(feature = "cuda")]
impl_local_allocator_selector!(mnemosyne_backend::CudaGddrBackend);
#[cfg(feature = "cuda")]
impl_local_allocator_selector!(mnemosyne_backend::CudaHostPinnedBackend);
