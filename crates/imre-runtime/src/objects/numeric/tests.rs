use super::{Format::*, *};
use crate::{ObjectOwner, StorageCell};

fn array(format: Format, values: &[f64]) -> View {
    let words: Vec<_> = values.iter().map(|f| f.to_bits() as usize).collect();
    View::array(format, &words).ok().unwrap()
}

fn root(view: View) -> ObjectOwner {
    let storage = Storage::MemoryView(view.share().ok().unwrap());
    ObjectOwner::new(Object(StorageCell::new(storage)))
}

#[test]
fn writes_through_a_cast_reach_the_array_and_outlive_intermediate_views() {
    let scores = array(Float, &[1., 2., 3., 4., 5., 6.]);
    let weak = Shared::downgrade(&scores.data);
    let matrix = {
        let bytes = scores.cast(Byte, None).ok().unwrap();
        root(
            bytes
                .cast(Float, Some(&[3, 2].map(Int::from_usize)))
                .ok()
                .unwrap(),
        )
    };
    let export = export(&matrix);
    assert_eq!(ObjectOwner::as_ptr(&matrix).addr() & 15, 0);
    assert_eq!(kind(&matrix), Some(NumericKind::FloatView));
    assert_eq!(export.buf, scores.data.ptr());
    assert_eq!(
        (export.format, export.itemsize, export.ndim, export.len),
        (c"f", 4, 2, 24)
    );
    let last = Int::small(-1).unwrap();
    let buf = export.buf.cast::<f32>();
    assert!(buf.is_aligned());

    // SAFETY: matrix retains six writable floats and metadata for both axes.
    unsafe {
        buf.add(5).write(19.);
        assert_eq!(scores.data.get(&last).ok(), Some(19.));
        let image = scores.data.snapshot().ok().unwrap();
        drop(scores);
        assert_eq!(std::slice::from_raw_parts(export.shape, 2), &[3, 2]);
        assert_eq!(std::slice::from_raw_parts(export.strides, 2), &[8, 4]);
        buf.add(5).write(-0.0);
        assert_eq!(
            weak.upgrade().unwrap().get(&last).ok().unwrap().to_bits(),
            (-0.0_f64).to_bits()
        );
        assert_eq!(&image[20..], &19_f32.to_ne_bytes());
    }
    drop(matrix);
    assert!(weak.upgrade().is_none());
}

#[test]
fn a_byte_view_cannot_reinterpret_a_different_float_width() {
    // Both backing allocations are the right size to fit either format.
    for (backing, requested) in [(Double, Float), (Float, Double)] {
        let array = array(backing, &[1., 2.]);
        let bytes = array.cast(Byte, None).ok().unwrap();
        assert!(bytes.cast(backing, None).is_ok());
        assert!(
            bytes
                .cast(requested, None)
                .is_err_and(|e| e.is_kind(Kind::TypeError))
        );
    }
}

#[test]
fn scalar_and_empty_views_export_different_shapes() {
    let x = f64::from_bits(0xfff0_0000_0000_0001);
    let bytes = array(Double, &[x]).cast(Byte, None).ok().unwrap();
    let scalar = bytes.cast(Double, Some(&[])).ok().unwrap();
    assert_eq!(
        scalar.data.snapshot().ok().unwrap().as_slice(),
        x.to_ne_bytes()
    );
    assert!(scalar.len().is_err_and(|e| e.is_kind(Kind::TypeError)));
    let scalar = root(scalar);
    let e = export(&scalar);
    assert_eq!((e.len, e.ndim), (8, 0));
    assert!(e.buf.cast::<f64>().is_aligned());
    assert!(e.shape.is_null() && e.strides.is_null());

    let empty = array(Double, &[]).cast(Byte, None).ok().unwrap();
    assert!(matches!(&*empty.data, Data::Double(data) if data.capacity() > 0));
    assert_eq!(empty.len().ok(), Some(0));
    assert!(empty.data.snapshot().ok().unwrap().is_empty());
    assert!(empty.cast(Double, Some(&[])).is_err());
    let empty = root(empty);
    assert_eq!(kind(&empty), Some(NumericKind::ByteView));
    let e = export(&empty);
    assert_eq!((e.len, e.ndim), (0, 1));
    assert!(!e.buf.is_null());
    // SAFETY: the empty vector is rank one and still rooted.
    assert_eq!(unsafe { (*e.shape, *e.strides) }, (0, 1));
}

#[test]
fn only_exact_full_buffer_shapes_can_be_published() {
    let view = array(Double, &[0.; 12]).cast(Byte, None).ok().unwrap();
    let cast = |shape: &[usize]| {
        let dims: Vec<_> = shape.iter().copied().map(Int::from_usize).collect();
        view.cast(Double, Some(&dims))
    };
    assert_eq!(
        cast(&[2, 3, 2]).ok().unwrap().layout.as_slice(),
        &[2, 3, 2, 48, 16, 8]
    );
    for (shape, kind) in [
        (&[2, 3][..], Kind::TypeError),
        (&[12, 0], Kind::ValueError),
        (&[usize::MAX], Kind::OverflowError),
        (&[isize::MAX as usize], Kind::ValueError),
        (&[1; 65], Kind::ValueError),
    ] {
        assert!(cast(shape).is_err_and(|e| e.is_kind(kind)), "{shape:?}");
    }
    let mut max_rank = [1; 64];
    max_rank[0] = 12;
    let tensor = cast(&max_rank).ok().unwrap();
    assert_eq!(tensor.rank(), 64);
    assert_eq!(&tensor.layout[64..], &[8; 64]);
    assert!(
        tensor
            .cast(Byte, Some(&[12, 8].map(Int::from_usize)))
            .is_err()
    );
}
