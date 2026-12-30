//! Read-only DictReader rows share one ordered mapping of names to column positions.

use std::fmt::{self, Write};

use super::{Error, Input, Int, Object, Result, Storage, StorageCell, Str, Words, finish, object};
use crate::objects::words::{NULLABLE, WordKind};
use crate::objects::{exceptions::write_string_repr, mappings, values};
use crate::{ObjectOwner, Word, usize_of};

#[derive(Default)]
pub(super) struct Dict {
    columns: Option<ObjectOwner>,
    width: usize,
    pub(super) line_num: usize,
}

pub(in crate::objects) struct DictRow {
    columns: ObjectOwner,
    fields: Words,
    surplus: Option<ObjectOwner>,
}

impl Dict {
    pub(super) fn next(&mut self, input: &mut Input) -> Result<Option<ObjectOwner>> {
        if self.columns.is_none() {
            let Some(header) = input.next()? else {
                return Ok(None);
            };
            // A duplicate keeps its original position in the mapping and
            // always takes its last column's value, even on a short row.
            // SAFETY: imre_dict_new transfers ownership of a fresh dict[str, int].
            let columns = unsafe { ObjectOwner::from_raw(mappings::imre_dict_new(3, 2)) };
            for (index, &key) in header.values.iter().enumerate() {
                // SAFETY: the parser owns each exact str. An index into its
                // word buffer always fits a small tagged integer.
                unsafe {
                    mappings::dict_set(
                        ObjectOwner::as_ptr(&columns),
                        key,
                        ((index as Word) << 1) | 1,
                    )?;
                }
            }
            self.width = header.values.len();
            self.columns = Some(columns);
            self.line_num = input.line_num;
        }

        // DictReader updates line_num after the first pull and after skipping
        // blanks successfully. A later error or EOF leaves the first count.
        let Some(mut fields) = input.next()? else {
            return Ok(None);
        };
        self.line_num = input.line_num;
        while fields.values.is_empty() {
            let Some(next) = input.next()? else {
                return Ok(None);
            };
            fields = next;
        }
        self.line_num = input.line_num;

        let surplus = if fields.values.len() > self.width {
            let mut extra = Words::new(3);
            extra
                .values
                .try_reserve(fields.values.len() - self.width)
                .map_err(|_| Error::allocation())?;
            extra.values.extend(fields.values.drain(self.width..));
            Some(extra.into_object())
        } else {
            None
        };
        let row = DictRow {
            columns: self.columns.as_ref().unwrap().clone(),
            fields,
            surplus,
        };
        Ok(Some(ObjectOwner::new(Object(StorageCell::new(
            Storage::CsvRow(Box::new(row)),
        )))))
    }
}

impl DictRow {
    /// The original input owns each cell. Missing cells use the nullable str ABI.
    fn cell(&self, position: Word) -> Word {
        self.fields
            .values
            .get(usize_of(position >> 1))
            .copied()
            .unwrap_or(0)
    }

    pub(in crate::objects) fn write_repr(&self, out: &mut values::ReprWriter<'_>) -> fmt::Result {
        out.write_char('{')?;
        let mut sep = "";
        // SAFETY: the shared columns map is immutable. The row roots every
        // nullable str and the optional list[str] throughout formatting.
        unsafe {
            self.columns.0.with(|s| -> fmt::Result {
                for (name, position) in s.dictionary().string_entries() {
                    out.write_str(sep)?;
                    write_string_repr(name, out)?;
                    out.write_str(": ")?;
                    values::try_write_repr(out, self.cell(position), WordKind::new(NULLABLE | 3))?;
                    sep = ", ";
                }
                Ok(())
            })?;
            if let Some(extra) = &self.surplus {
                out.write_str(sep)?;
                out.write_str("None: ")?;
                values::try_write_repr(out, ObjectOwner::as_ptr(extra) as Word, WordKind::OBJECT)?;
            }
        }
        out.write_char('}')
    }
}

/// # Safety
/// The caller roots a dictionary row for this read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_csv_row_len(value: *const Object) -> Word {
    // SAFETY: the row owns the immutable dictionary of distinct field names.
    unsafe {
        object(value).0.with(|storage| {
            let Storage::CsvRow(row) = storage else {
                unreachable!()
            };
            let count = row.columns.0.with(|s| s.mapping_or_set_len().unwrap());
            Int::from_usize(count + usize::from(row.surplus.is_some())).into_raw()
        })
    }
}

/// # Safety
/// The caller roots a dictionary row and an exact str key, or uses null for None.
/// The result transfers a nullable str (str key) or a list[str] (None key).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_csv_field(
    value: *const Object,
    key: *const Str,
    required: u32,
) -> Word {
    // SAFETY: the columns use str keys and tagged indices. Every resulting
    // cell is rooted through acquisition, including the mutable surplus list.
    let result = unsafe {
        object(value).0.with(|storage| {
            let Storage::CsvRow(row) = storage else {
                unreachable!()
            };
            if key.is_null() {
                if let Some(list) = &row.surplus {
                    return Ok(ObjectOwner::into_raw(list.clone()) as Word);
                }
            } else if let Some(index) =
                mappings::lookup(ObjectOwner::as_ptr(&row.columns), key as Word)
            {
                return Ok(WordKind::new(NULLABLE | 3)
                    .acquire(row.cell(index.word))
                    .into_word());
            }
            if required == 0 {
                return Ok(0);
            }
            let kind = if key.is_null() {
                WordKind::new(0)
            } else {
                WordKind::STR
            };
            Err(Error::key(kind.acquire(key as Word)))
        })
    };
    finish(result, 0)
}
