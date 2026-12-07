//! Append-only rows of integer pairs whose row and tuple identities never escape.
use super::{Object, Storage, StorageCell, object};
use crate::Word;
use crate::objects::exceptions::{Error, finish};
use crate::{Int, ObjectOwner, index, list_subscript_index};
// The last cell doubles as a row length while fewer than four cells are live.
// Real cells have one of their low two bits set. A larger multiple of four
// refers to an overflow row, so the common case uses exactly four words.
type Row = [Word; 4];

#[inline]
fn inline_len(last: Word) -> Option<usize> {
    if last & 3 != 0 {
        Some(4)
    } else if last < 16 {
        Some((last >> 2) as usize)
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
    fn values(&self, row: usize) -> &[Word] {
        let row = &self.rows[row];
        match inline_len(row[3]) {
            Some(len) => &row[..len],
            None => &self.overflow[(row[3] >> 2) as usize - 4],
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
            ((self.wide.len() << 2) | 2) as Word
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
                row[3] = ((self.overflow.len() + 4) << 2) as Word;
                self.overflow.push(cells);
            }
            Some(len) => {
                row[3] = ((len + 1) << 2) as Word;
                row[len] = cell;
            }
            None => {
                let cells = &mut self.overflow[(row[3] >> 2) as usize - 4];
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
    let count = stop >> 1;
    // SAFETY: the checked loop performs no other operations or callbacks.
    unsafe {
        object(table).0.with_mut(|s| {
            let rows = &mut s.pair_table_mut().rows;
            if rows.try_reserve_exact(crate::word_to_usize(count)).is_err() {
                return false;
            }
            rows.resize_with(rows.len() + crate::word_to_usize(count), Row::default);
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
            s.pair_table_mut().push(
                crate::word_to_usize(row >> 1),
                &Int::borrow(x),
                &Int::borrow(y),
            )?;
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
        object(table).0.with(|s| {
            Int::from_usize(s.pair_table().values(crate::word_to_usize(row >> 1)).len()).into_raw()
        })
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
            let values = s.pair_table().values(crate::word_to_usize(row >> 1));
            let i = index(list_subscript_index(&Int::borrow(at))?, values.len())?;
            let cell = values[i];
            if cell & 1 != 0 {
                Ok((cell >> (32 * field)) as i32 as i64 as Word)
            } else {
                Ok(s.pair_table().wide[(cell >> 2) as usize][field as usize]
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
