use super::*;
use crate::objects::exceptions::{Kind, imre_error_take, imre_exception_matches};
use crate::{BigInt, Int, ObjectOwner};

/// The callback must preserve the slot contract of the exported helpers.
unsafe fn build(
    initial: BytesOwner,
    updates: impl FnOnce(&mut *const Bytes, &mut u8),
) -> BytesOwner {
    let mut slot = BytesOwner::into_raw(initial);
    let mut reversed = 0;
    updates(&mut slot, &mut reversed);
    // SAFETY: these slots still describe the same accumulator and transfer
    // their one owned reference to the result after the final read.
    unsafe {
        imre_bytes_prepend_finish(&mut slot, &mut reversed);
        assert_eq!(reversed, 0);
        BytesOwner::from_raw(slot)
    }
}

#[test]
fn a_single_nonempty_slice_keeps_its_ordinary_identity() {
    let block = BytesOwner::new(b"abc\xff".to_vec());
    let big = Int::new(BigInt::from(1u8) << 200);
    let last = Int::small(-1).unwrap();
    let byte = try_copied_bytes(b"\xff").ok().unwrap();
    for (start, expected) in [(0, &block), (last.0, &byte)] {
        // SAFETY: block and the bounds stay rooted through both updates.
        let result = unsafe {
            build(BytesOwner::default(), |slot, rev| {
                let source = block.as_ptr();
                assert_eq!(imre_bytes_prepend_slice(slot, rev, source, start, big.0), 1);
                assert_eq!(imre_bytes_prepend_slice(slot, rev, source, big.0, start), 1);
                assert_eq!(*rev, 0);
            })
        };
        assert!(BytesOwner::ptr_eq(&result, expected));
    }
}

#[test]
fn a_prefix_can_borrow_the_initial_suffix() {
    let suffix = BytesOwner::new(b"x\0yz".to_vec());
    let original = suffix.c_buffer().unwrap();
    let lead = BytesOwner::new(b"AB".to_vec());
    let last_pair = Int::small(-2).unwrap();
    let digit = Int::from_usize(255);
    // SAFETY: only the initial, forward result is its own prefix. Independent
    // owners root all later inputs, as well as the C view of the initial bytes.
    unsafe {
        let result = build(suffix.clone(), |slot, rev| {
            assert_eq!(
                imre_bytes_prepend_slice(slot, rev, *slot, last_pair.0, 0),
                1
            );
            assert_ne!(*rev, 0);
            assert_eq!(imre_bytes_prepend_int(slot, rev, digit.0), 1);
            assert_eq!(imre_bytes_prepend_slice(slot, rev, lead.as_ptr(), 0, 0), 1);
        });
        assert_eq!(BytesOwner::strong_count(&suffix), 1);
        assert_eq!(
            std::slice::from_raw_parts(original, suffix.len() + 1),
            b"x\0yz\0"
        );
        let terminated = result.c_buffer().unwrap();
        assert_eq!(
            std::slice::from_raw_parts(terminated, result.len() + 1),
            b"AB\xffyzx\0yz\0"
        );
    }
}

#[test]
fn a_failed_update_keeps_the_reserved_buffer_and_prior_bytes() {
    let invalid = Int::new(BigInt::from(1u8) << 200);
    let nul = Int::from_usize(0);
    let mut storage = std::ptr::null();
    // SAFETY: the first prepend creates a private result. We'll compare
    // storage addresses only. No borrow survives an update.
    let result = unsafe {
        build(BytesOwner::new(vec![0]), |slot, rev| {
            assert_eq!(imre_bytes_prepend_int(slot, rev, nul.0), 1);
            storage = edit_private(slot, |bytes| {
                bytes.reserve(256);
                bytes.as_ptr()
            });
            assert_eq!(imre_bytes_prepend_int(slot, rev, invalid.0), 0);
            let error = imre_error_take();
            assert!(!error.is_null());
            let error = ObjectOwner::from_raw(error);
            assert_eq!(
                imre_exception_matches(ObjectOwner::as_ptr(&error), Kind::ValueError as u32),
                1
            );
            for n in 0..256 {
                let digit = Int::from_usize(n);
                assert_eq!(imre_bytes_prepend_int(slot, rev, digit.0), 1);
            }
        })
    };
    assert_eq!(result.as_slice().as_ptr(), storage);
    assert!(result.iter().copied().eq((0..=255).rev().chain([0, 0])));
}
