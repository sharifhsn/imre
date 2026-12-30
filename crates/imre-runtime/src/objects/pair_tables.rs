//! Rows of integer pairs whose row and tuple identities never escape.
use super::{Object, Storage, StorageCell, object};
use crate::objects::exceptions::{Error, finish};
use crate::{Int, ObjectOwner, index, list_subscript_index};
use crate::{Word, usize_of};
// The last cell doubles as a row length while fewer than four cells are live.
// Real cells have one of their low two bits set. A larger multiple of four
// refers to an overflow row, so the common case uses exactly four words.
type Row = [Word; 4];

#[inline]
fn inline_len(last: Word) -> Option<usize> {
    if last & 3 != 0 {
        Some(4)
    } else if last < 16 {
        Some(usize_of(last >> 2))
    } else {
        None
    }
}

#[derive(Default)]
pub(super) struct Table {
    rows: Vec<Row>,
    overflow: Vec<Vec<Word>>,
    // Two signed 32-bit tagged words fit in one cell. An even cell indexes
    // the full-width owning pair, including arbitrary-precision integers.
    wide: Vec<[Int; 2]>,
}

impl Table {
    fn sort_row(&mut self, row: usize, reverse: bool) {
        let row = &mut self.rows[row];
        let cells = match inline_len(row[3]) {
            Some(n) => &mut row[..n],
            None => &mut self.overflow[usize_of((row[3] >> 2) - 4)][..],
        };
        if self.wide.is_empty() {
            // Put the first component in the high half, then bias both
            // signed tagged words. One unsigned comparison orders the pair.
            let bias = if reverse {
                0x7fff_ffff_7fff_ffff
            } else {
                0x8000_0000_8000_0000
            };
            let key = |cell: &Word| cell.rotate_left(32) ^ bias;
            super::stdlib::stable_sort(cells, |a, b| key(a).cmp(&key(b)));
            return;
        }
        let field = |cell: Word, i: usize| {
            if cell & 1 != 0 {
                (cell >> (32 * i)) as i32 as i64 as Word
            } else {
                self.wide[usize_of(cell >> 2)][i].0
            }
        };
        super::stdlib::stable_sort(cells, |&a, &b| {
            // SAFETY: a compact component is an immediate; the wide pool
            // roots every other integer until after the sort.
            let compare = |i| unsafe { super::stdlib::compare_int(field(a, i), field(b, i)) };
            let order = compare(0).then_with(|| compare(1));
            if reverse { order.reverse() } else { order }
        });
    }

    fn values(&self, row: usize) -> &[Word] {
        let row = &self.rows[row];
        match inline_len(row[3]) {
            Some(len) => &row[..len],
            None => &self.overflow[usize_of((row[3] >> 2) - 4)],
        }
    }

    fn push(
        &mut self,
        row: usize,
        left: &Int,
        right: &Int,
    ) -> crate::objects::exceptions::Result<()> {
        let (x, y) = (left.0, right.0);
        let compact =
            x & y & 1 != 0 && x as i32 as i64 as Word == x && y as i32 as i64 as Word == y;
        let cell = if compact {
            (x as u32 as Word) | ((y as u32 as Word) << 32)
        } else {
            self.wide.try_reserve(1).map_err(|_| Error::allocation())?;
            ((self.wide.len() as Word) << 2) | 2
        };
        let row = &mut self.rows[row];
        match inline_len(row[3]) {
            Some(4) => {
                let mut cells = Vec::new();
                cells.try_reserve(8).map_err(|_| Error::allocation())?;
                self.overflow
                    .try_reserve(1)
                    .map_err(|_| Error::allocation())?;
                cells.extend_from_slice(row);
                cells.push(cell);
                row[3] = ((self.overflow.len() + 4) as Word) << 2;
                self.overflow.push(cells);
            }
            Some(len) => {
                row[3] = ((len + 1) as Word) << 2;
                row[len] = cell;
            }
            None => {
                let cells = &mut self.overflow[usize_of((row[3] >> 2) - 4)];
                cells.try_reserve(1).map_err(|_| Error::allocation())?;
                cells.push(cell);
            }
        }
        if !compact {
            self.wide.push([left.clone(), right.clone()]);
        }
        Ok(())
    }
}

impl Storage {
    fn pair_table(&self) -> &Table {
        let Self::PairTable(table) = self else {
            unreachable!("expected pair table")
        };
        table
    }
    fn pair_table_mut(&mut self) -> &mut Table {
        let Self::PairTable(table) = self else {
            unreachable!("expected pair table")
        };
        table
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_pair_table_new() -> *const Object {
    let result = allocator_api2::boxed::Box::try_new(Table::default()).and_then(|table| {
        ObjectOwner::try_new(Object(StorageCell::new(Storage::PairTable(table))))
    });
    finish(
        result
            .map(ObjectOwner::into_raw)
            .map_err(|_| Error::allocation()),
        std::ptr::null(),
    )
}

/// # Safety
/// All table operations require a rooted compiler-created table. Integer inputs
/// remain rooted for the call. No storage borrow crosses a call into Python.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_pair_table_add_row(table: *const Object) -> u32 {
    // SAFETY: the compiler roots the table for this nonreentrant append.
    let result = unsafe {
        object(table).0.with_mut(|storage| {
            let rows = &mut storage.pair_table_mut().rows;
            rows.try_reserve(1).map_err(|_| Error::allocation())?;
            rows.push(Row::default());
            Ok(1)
        })
    };
    finish(result, 0)
}

/// Stable lexicographic order, preserving the exact integer owners.
///
/// # Safety
/// The caller roots the table, owns the only active access to its storage
/// and supplies an in-bounds tagged row index.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_pair_table_sort_row(
    table: *const Object,
    row: Word,
    reverse: u32,
) -> u32 {
    // SAFETY: the scalar comparison cannot reenter the caller.
    unsafe {
        object(table).0.with_mut(|s| {
            s.pair_table_mut()
                .sort_row(usize_of(row >> 1), reverse != 0);
        });
    }
    1
}

/// Try a whole unit-step range of empty-row appends. A refused reservation
/// leaves the table intact so the scalar loop can expose any partial progress.
///
/// # Safety
/// The caller roots an append-only pair table with no observable row identities.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_pair_table_try_add_rows(table: *const Object, stop: Word) -> bool {
    // One speculative reservation is bounded; large or nonpositive Python
    // ranges keep the ordinary loop and its original allocation behavior.
    if stop & 1 == 0 || !(1..=1_048_576).contains(&(stop >> 1)) {
        return false;
    }
    let count = usize_of(stop >> 1);
    // SAFETY: the checked loop performs no other operations or callbacks.
    unsafe {
        object(table).0.with_mut(|s| {
            let rows = &mut s.pair_table_mut().rows;
            if rows.try_reserve_exact(count).is_err() {
                return false;
            }
            rows.resize_with(rows.len() + count, Row::default);
            true
        })
    }
}

/// # Safety
/// The table is rooted, as is the arbitrary-precision Python index.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_pair_table_index(table: *const Object, at: Word) -> Word {
    // SAFETY: borrow the immutable integer and the current table length only.
    let result = unsafe {
        object(table).0.with(|s| {
            index(
                list_subscript_index(&Int::borrow(at))?,
                s.pair_table().rows.len(),
            )
            .map(|i| Int::from_usize(i).into_raw())
        })
    };
    finish(result, 0)
}

/// # Safety
/// The small row index has already been normalized against this same table.
/// Appending further rows preserves it while evaluating either integer field.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_pair_table_push(
    table: *const Object,
    row: Word,
    x: Word,
    y: Word,
) -> u32 {
    // SAFETY: inputs are rooted, and cloning a native int cannot reenter.
    let result = unsafe {
        object(table).0.with_mut(|s| {
            s.pair_table_mut()
                .push(usize_of(row >> 1), &Int::borrow(x), &Int::borrow(y))?;
            Ok(1)
        })
    };
    finish(result, 0)
}

/// # Safety
/// The table is rooted during the read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_pair_table_len(table: *const Object) -> Word {
    // SAFETY: no reference escapes this read.
    unsafe {
        object(table)
            .0
            .with(|s| Int::from_usize(s.pair_table().rows.len()).into_raw())
    }
}

/// # Safety
/// The normalized row index belongs to this rooted, append-only table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_pair_table_row_len(table: *const Object, row: Word) -> Word {
    // SAFETY: rows can grow or move, so acquire the current row on each call.
    unsafe {
        object(table)
            .0
            .with(|s| Int::from_usize(s.pair_table().values(usize_of(row >> 1)).len()).into_raw())
    }
}

/// # Safety
/// The normalized row index belongs to this rooted table. The column is zero
/// or one, and the result transfers one owned native integer on success.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_pair_table_field(
    table: *const Object,
    row: Word,
    at: Word,
    field: u32,
) -> Word {
    // SAFETY: only an independently owned integer escapes this read.
    let result = unsafe {
        object(table).0.with(|s| {
            let values = s.pair_table().values(usize_of(row >> 1));
            let i = index(list_subscript_index(&Int::borrow(at))?, values.len())?;
            let cell = values[i];
            if cell & 1 != 0 {
                Ok((cell >> (32 * field)) as i32 as i64 as Word)
            } else {
                Ok(s.pair_table().wide[usize_of(cell >> 2)][field as usize]
                    .clone()
                    .into_raw())
            }
        })
    };
    finish(result, 0)
}

#[repr(C)]
pub struct View {
    data: *const Word,
    tagged_len: Word,
}

/// # Safety
/// The caller provides a writable view slot. It roots the table and proves that
/// no row or table mutation can occur while reading the returned buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_pair_table_view(
    table: *const Object,
    at: Word,
    view: *mut View,
) -> Word {
    // SAFETY: the table will stay unchanged throughout use of the view. Publish
    // both fields only after validating the index, preserving the old binding on error.
    let result = unsafe {
        object(table).0.with(|s| {
            let table = s.pair_table();
            let i = index(list_subscript_index(&Int::borrow(at))?, table.rows.len())?;
            let row = table.values(i);
            view.write(View {
                data: row.as_ptr(),
                tagged_len: Int::from_usize(row.len()).into_raw(),
            });
            Ok(Int::from_usize(i).into_raw())
        })
    };
    finish(result, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_pair_order_keeps_indices_and_distinct_wide_owners() {
        for reverse in [false, true] {
            for n in [0, 1, 2, 3, 4, 5, 130, 1041] {
                for wide in [false, true] {
                    let mut list = Table::default();
                    list.rows.push(Row::default());
                    let mut expected = Vec::new();
                    let keys = [
                        [1, 0],
                        [0, -3],
                        [1, -(1 << 30)],
                        [-1, 1],
                        [(1 << 30) - 1, (1 << 30) - 1],
                        if wide { [i64::MIN, i64::MAX] } else { [1, -2] },
                        if wide { [1, i64::MAX] } else { [0, 0] },
                    ];
                    for i in 0..n {
                        let key = keys[i % keys.len()];
                        list.push(0, &Int::from(key[0]), &Int::from(key[1]))
                            .unwrap();
                        expected.push((key, list.values(0)[i]));
                    }
                    expected.sort_by(|(a, _), (b, _)| if reverse { b.cmp(a) } else { a.cmp(b) });
                    list.sort_row(0, reverse);
                    assert_eq!(
                        list.values(0),
                        expected.iter().map(|t| t.1).collect::<Vec<_>>()
                    );
                }
            }
        }
    }
}
