use core::alloc::{GlobalAlloc, Layout};
use mnemosyne::{BinStatsWindow, Mnemosyne};

#[test]
fn signed_window_counts_frees_and_offsets_growth_across_size_classes() {
    let small = Layout::from_size_align(64, 8).expect("valid fixture layout");
    let large = Layout::from_size_align(128, 8).expect("valid fixture layout");

    // SAFETY: Each non-zero layout is valid, and each block is freed once
    // through the same allocator with its original layout.
    unsafe {
        let old = [Mnemosyne.alloc(small), Mnemosyne.alloc(small)];
        assert!(old.iter().all(|ptr| !ptr.is_null()));
        let free_only = BinStatsWindow::capture();
        Mnemosyne.dealloc(old[0], small);
        assert_eq!(free_only.net_live_bytes_delta(), -64);

        let mixed = BinStatsWindow::capture();
        Mnemosyne.dealloc(old[1], small);
        let new = Mnemosyne.alloc(large);
        assert!(!new.is_null());
        assert_eq!(mixed.net_live_bytes_delta(), 64);
        Mnemosyne.dealloc(new, large);
    }
}
