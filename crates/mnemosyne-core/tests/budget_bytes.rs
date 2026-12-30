//! Public budget contracts, including exact integer conversion boundaries.
use mnemosyne_core::quantity::{Byte, Information, IntegerUnitError};
use mnemosyne_core::{
    AcceleratorTileBudget, ActivationBytes, AtomicDomainBudget, DomainBudgetPolicy,
    DomainCapacityBytes, DomainPressure, HardLimitBytes, HeadroomBytes, MemoryDomainId,
    ReservationBytes, ReservedBytes, ScratchBytes, SoftLimitBytes, SramCapacityBytes, TileBytes,
    WeightBytes,
};

const POLICY: DomainBudgetPolicy =
    DomainBudgetPolicy::from_capacity_fraction(DomainCapacityBytes::new(u64::MAX), 50, 100);
const _: () = {
    assert!(size_of::<DomainBudgetPolicy>() == 16);
    assert!(size_of::<AtomicDomainBudget>() == 32);
    assert!(size_of::<SramCapacityBytes>() == size_of::<usize>());
    assert!(size_of::<TileBytes>() == size_of::<usize>());
    assert!(size_of::<ReservationBytes>() == 8);
    assert!(size_of::<AcceleratorTileBudget>() == 4 * size_of::<usize>());
};

#[test]
fn full_domain_range_and_zero_requests() {
    let b = AtomicDomainBudget::new(MemoryDomainId::HOST_UNIFIED, POLICY);
    assert_eq!(POLICY.soft_limit_bytes, SoftLimitBytes::new(u64::MAX / 2));
    assert_eq!(POLICY.hard_limit_bytes, HardLimitBytes::new(u64::MAX));
    assert_eq!(
        b.available_before_hard_limit(),
        HeadroomBytes::new(u64::MAX)
    );
    let max = ReservationBytes::new(u64::MAX);
    let full = Some(ReservedBytes::new(u64::MAX));
    assert_eq!(b.try_reserve(max), full);
    assert_eq!(b.try_reserve(ReservationBytes::new(1)), None);
    assert_eq!(b.try_reserve(ReservationBytes::ZERO), full);
    b.release(ReservationBytes::ZERO);
    assert_eq!(b.pressure(), DomainPressure::Critical);
    assert_eq!(b.available_before_hard_limit(), HeadroomBytes::ZERO);
    b.release(ReservationBytes::new(1));
    b.release(max);
    assert_eq!(b.reserved_bytes(), ReservedBytes::ZERO);
    assert_eq!(
        DomainBudgetPolicy::from_capacity_fraction(DomainCapacityBytes::new(u64::MAX), 255, 101),
        DomainBudgetPolicy::unlimited()
    );
}

#[test]
fn byte_roles_check_bits_only_at_the_boundary() {
    for bytes in [0, 1, (1_u64 << 53) + 1, u64::MAX / 8] {
        let bits = Information::<u64>::from_base(bytes * 8);
        assert_eq!(
            ReservationBytes::try_from(bits),
            Ok(ReservationBytes::new(bytes))
        );
        assert_eq!(
            Information::<u64>::try_from(DomainCapacityBytes::new(bytes)),
            Ok(bits)
        );
    }
    assert_eq!(
        ReservationBytes::new(u64::MAX / 8 + 1).try_to_information_u64(),
        Err(IntegerUnitError::Overflow)
    );
    assert_eq!(
        TileBytes::new(usize::MAX / 8 + 1).try_to_information(),
        Err(IntegerUnitError::Overflow)
    );
    assert_eq!(
        HardLimitBytes::try_from(Information::<usize>::from_base(7)),
        Err(IntegerUnitError::NotDivisible)
    );
    assert_eq!(
        SramCapacityBytes::try_from(Information::<u64>::from_base(9)),
        Err(IntegerUnitError::NotDivisible)
    );
    let large = Information::<u64>::try_from_unit::<Byte>(1_u64 << 32).expect("fits u64 bits");
    assert_eq!(
        DomainCapacityBytes::try_from(large),
        Ok(DomainCapacityBytes::new(1_u64 << 32))
    );
    if usize::BITS == 32 {
        assert_eq!(TileBytes::try_from(large), Err(IntegerUnitError::Overflow));
        assert_eq!(
            ReservationBytes::new(1_u64 << 32).try_to_information(),
            Err(IntegerUnitError::Overflow)
        );
    }
}

#[test]
fn residency_matches_wide_integer_reference() {
    for n in [0, 1, 2, 65536, usize::MAX / 2, usize::MAX - 1, usize::MAX] {
        for w in [0, 1, usize::MAX] {
            for s in [0, 1, usize::MAX] {
                let t = AcceleratorTileBudget::new(
                    ActivationBytes::new(n),
                    WeightBytes::new(w),
                    ScratchBytes::new(s),
                    1,
                )
                .expect("positive element count");
                let sum = n as u128 + w as u128 + s as u128;
                assert_eq!(
                    t.total_sram_bytes_per_tile(),
                    usize::try_from(sum).ok().map(TileBytes::new)
                );
                for cap in [0, 1, 65536, usize::MAX] {
                    let expected = if sum > usize::MAX as u128 {
                        0
                    } else if cap == 0 || sum == 0 {
                        u32::MAX
                    } else {
                        u32::try_from(cap as u128 / sum).unwrap_or(u32::MAX)
                    };
                    assert_eq!(
                        t.tiles_limited_by_sram(SramCapacityBytes::new(cap)),
                        expected
                    );
                }
            }
        }
    }
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn concurrent_holders_observe_unique_totals_and_exact_ceiling() {
    use std::sync::Barrier;
    let b = AtomicDomainBudget::new(
        MemoryDomainId::HOST_UNIFIED,
        DomainBudgetPolicy::from_capacity_fraction(DomainCapacityBytes::new(21), 100, 100),
    );
    let gate = Barrier::new(12);
    let mut totals = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..12)
            .map(|_| {
                scope.spawn(|| {
                    gate.wait();
                    let amount = ReservationBytes::new(3);
                    let total = b.try_reserve(amount);
                    gate.wait();
                    let held = b.reserved_bytes();
                    gate.wait();
                    if total.is_some() {
                        b.release(amount);
                    }
                    assert_eq!(held, ReservedBytes::new(21));
                    total
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().expect("worker completed"))
            .collect::<Vec<_>>()
    });
    totals.sort_unstable();
    assert_eq!(
        totals,
        (1..=7)
            .map(|n| ReservedBytes::new(3 * n))
            .collect::<Vec<_>>()
    );
    assert_eq!(b.reserved_bytes(), ReservedBytes::ZERO);
}
