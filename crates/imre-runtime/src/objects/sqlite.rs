//! Immediate consumption of cached statements on a native SQLite connection.
use super::exceptions::Result;
use super::records::{descriptor, tuples::tuple_from_words};
use super::words::{NULLABLE, WordKind};
use super::{
    Error, Int, Kind, Object, OwnedWord, Storage, StorageCell, Str, Words, finish, object, unions,
};
use crate::{Bytes, BytesOwner, ObjectOwner, StrOwner, Word, usize_of};
use imre_ast::sqlite::{Control, Execute};
use rusqlite::{Connection, ErrorCode, Statement, types::ValueRef};
use smallvec::SmallVec;

fn programming(message: impl Into<Str>) -> Error {
    Error::new(Kind::SqliteProgrammingError, message)
}

fn sql_error(error: rusqlite::Error) -> Error {
    use rusqlite::Error as Sql;
    let kind = match error.sqlite_error_code() {
        Some(ErrorCode::ConstraintViolation | ErrorCode::TypeMismatch) => {
            Kind::SqliteIntegrityError
        }
        Some(ErrorCode::TooBig) => Kind::SqliteDataError,
        Some(ErrorCode::OutOfMemory) => return Error::allocation(),
        Some(
            ErrorCode::DatabaseCorrupt
            | ErrorCode::NotADatabase
            | ErrorCode::AuthorizationForStatementDenied,
        ) => Kind::SqliteDatabaseError,
        _ => Kind::SqliteOperationalError,
    };
    match error {
        Sql::MultipleStatement => programming("You can only execute one statement at a time."),
        Sql::SqlInputError { msg, .. } | Sql::SqliteFailure(_, Some(msg)) => Error::new(kind, msg),
        other => Error::new(kind, other.to_string()),
    }
}

fn open(path: &str) -> Result<*const Object> {
    if path.contains('\0') {
        return Err(Error::new(Kind::ValueError, "embedded null byte"));
    }
    // The bundled library can parse file: URIs even without SQLITE_OPEN_URI.
    // Keep the ordinary filename semantics of uri=False.
    let filename;
    let path = if path.starts_with("file:") {
        filename = format!("./{path}");
        filename.as_str()
    } else {
        path
    };
    use rusqlite::OpenFlags;
    let flags = OpenFlags::default() & !OpenFlags::SQLITE_OPEN_URI;
    let db = Connection::open_with_flags(path, flags).map_err(sql_error)?;
    // The bundled library enables this option by default. Python leaves it off.
    db.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY,
        false,
    )
    .map_err(sql_error)?;
    db.set_prepared_statement_cache_capacity(128);
    let storage = Storage::Sqlite(Some(Box::new(db)));
    Ok(ObjectOwner::into_raw(ObjectOwner::new(Object(
        StorageCell::new(storage),
    ))))
}

/// # Safety
/// The compiler roots the database path for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_sqlite_connect(path: *const Str) -> *const Object {
    // SAFETY: the input is an immutable native string.
    finish(open(unsafe { &*path }), std::ptr::null())
}

fn connection(s: &Storage) -> Result<&Connection> {
    let Storage::Sqlite(slot) = s else {
        unreachable!()
    };
    let db = slot
        .as_ref()
        .ok_or_else(|| programming("Cannot operate on a closed database."))?;
    Ok(db.downcast_ref().expect("SQLite connection"))
}

/// # Safety
/// The caller holds the receiver alive. These operations cannot invoke user code.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_sqlite_control(db: *const Object, op: Control) {
    // SAFETY: No statement or concurrent borrow can outlive its call.
    let result = unsafe {
        object(db).0.with_mut(|s| {
            if op == Control::Close {
                *s = Storage::Sqlite(None);
            } else {
                let db = connection(s)?;
                if !db.is_autocommit() {
                    db.execute_batch(if op == Control::Commit {
                        "COMMIT"
                    } else {
                        "ROLLBACK"
                    })
                    .map_err(sql_error)?;
                }
            }
            Ok(())
        })
    };
    finish(result, ());
}

// CPython's default, legacy transaction control tests the leading SQL
// keyword after comments. In particular a WITH prefix does not start a transaction.
fn starts_transaction(mut sql: &str) -> bool {
    loop {
        sql = sql.trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
        if let Some(tail) = sql.strip_prefix("--") {
            sql = tail.split_once('\n').map_or("", |(_, tail)| tail);
        } else if let Some(tail) = sql.strip_prefix("/*") {
            sql = tail.split_once("*/").map_or("", |(_, tail)| tail);
        } else {
            return ["insert", "update", "delete", "replace"].iter().any(|op| {
                sql.get(..op.len())
                    .is_some_and(|word| word.eq_ignore_ascii_case(op))
            });
        }
    }
}

fn check_count(expected: usize, actual: usize) -> Result<()> {
    if expected != actual {
        return Err(programming(format!(
            "Incorrect number of bindings supplied. The current statement uses {expected}, and there are {actual} supplied."
        )));
    }
    Ok(())
}

/// The caller roots an exact fixed tuple or supplies null for omitted parameters.
unsafe fn bind(stmt: &mut Statement<'_>, tuple: *const Word) -> Result<()> {
    if tuple.is_null() {
        return check_count(stmt.parameter_count(), 0);
    }
    // SAFETY: the descriptor describes each rooted, scalar field. SQLite copies
    // borrowed text/blob data before returning from raw_bind_parameter.
    unsafe {
        let fields = descriptor(tuple);
        check_count(stmt.parameter_count(), usize_of(fields.length))?;
        for i in 0..usize_of(fields.length) {
            let index = i + 1;
            if let Some(name) = stmt.parameter_name(index)
                && !name.starts_with('?')
            {
                return Err(programming(format!(
                    "Binding {index} ('{name}') is a named parameter, but you supplied a sequence which requires nameless (qmark) placeholders."
                )));
            }
            let kind = WordKind::new(*fields.kinds.add(i));
            let word = kind.read_record_field(tuple.add(i));
            let value = match kind.raw() {
                0 => ValueRef::Null,
                1 => ValueRef::Integer(word as i64),
                2 => ValueRef::Integer(Int::borrow(word).to_i64().ok_or_else(|| {
                    Error::new(
                        Kind::OverflowError,
                        "Python int too large to convert to SQLite INTEGER",
                    )
                })?),
                3 => ValueRef::Text((*(word as *const Str)).as_bytes()),
                7 => ValueRef::Real(f64::from_bits(word as u64)),
                8 => ValueRef::Blob(&*(word as *const Bytes)),
                _ => unreachable!("sqlite3 fixed parameter type"),
            };
            stmt.raw_bind_parameter(index, rusqlite::types::ToSqlOutput::Borrowed(value))
                .map_err(sql_error)?;
        }
    }
    Ok(())
}

fn read_row(row: &rusqlite::Row<'_>) -> Result<OwnedWord> {
    let mut fields = SmallVec::<[OwnedWord; 4]>::new();
    for index in 0..row.as_ref().column_count() {
        let word = match row.get_ref(index).map_err(sql_error)? {
            ValueRef::Null => 0,
            ValueRef::Integer(n) => unions::integer(Int::from(n)),
            // SAFETY: pass the unboxed bits for a non-optional float.
            ValueRef::Real(f) => unsafe {
                unions::imre_union_from_float(f.to_bits() as Word, false)
            },
            ValueRef::Text(bytes) => {
                let value = std::str::from_utf8(bytes).map_err(|_| {
                    Error::new(
                        Kind::SqliteOperationalError,
                        "Could not decode SQLite text as UTF-8",
                    )
                })?;
                StrOwner::into_raw(super::literal_string(value)) as Word
            }
            ValueRef::Blob(bytes) => {
                (BytesOwner::into_raw(BytesOwner::new(bytes.to_vec())) as Word) | 1
            }
        };
        // SAFETY: each arm transfers one owner encoded in the nullable scalar union.
        fields.push(unsafe { OwnedWord::from_owned(word, WordKind::new(NULLABLE | 9)) });
    }
    tuple_from_words(fields.into_iter())
}

unsafe fn execute(
    db: &Connection,
    sql: &str,
    params: *const Word,
    mode: Execute,
) -> Result<Word> {
    if sql.contains('\0') {
        return Err(programming("the query contains a null character"));
    }
    let mut stmt = match db.prepare_cached(sql) {
        Ok(stmt) => stmt,
        Err(rusqlite::Error::Empty) if mode != Execute::Many => {
            if !params.is_null() {
                // SAFETY: non-batch calls receive a fixed tuple.
                check_count(0, usize_of(unsafe { descriptor(params) }.length))?;
            }
            return Ok(if mode == Execute::All {
                ObjectOwner::into_raw(Words::new(6).into_object()) as Word
            } else {
                0
            });
        }
        Err(rusqlite::Error::Empty) => {
            return Err(programming(
                "executemany() can only execute DML statements.",
            ));
        }
        Err(error) => return Err(sql_error(error)),
    };
    if mode == Execute::Many && stmt.readonly() {
        return Err(programming(
            "executemany() can only execute DML statements.",
        ));
    }
    if db.is_autocommit() && starts_transaction(sql) {
        db.execute_batch("BEGIN").map_err(sql_error)?;
    }
    if mode == Execute::Many {
        // SAFETY: the caller roots a list of immutable parameter tuples.
        // Binding and stepping SQLite cannot reenter or change that list.
        return unsafe {
            object(params.cast()).0.with(|s| {
                for &tuple in &s.sequence()?.values {
                    bind(&mut stmt, tuple as *const Word)?;
                    stmt.raw_query().next().map_err(sql_error)?;
                }
                Ok(0)
            })
        };
    }
    // SAFETY: execute roots its fixed parameter tuple, if present.
    unsafe { bind(&mut stmt, params)? };
    let mut rows = stmt.raw_query();
    match mode {
        Execute::All => {
            let mut list = Words::new(6);
            while let Some(row) = rows.next().map_err(sql_error)? {
                list.values.push(read_row(row)?.into_word());
            }
            Ok(ObjectOwner::into_raw(list.into_object()) as Word)
        }
        Execute::One => {
            let Some(row) = rows.next().map_err(sql_error)? else {
                return Ok(0);
            };
            let result = read_row(row)?;
            // CPython advances before returning, including errors on the next row.
            rows.next().map_err(sql_error)?;
            Ok(result.into_word())
        }
        Execute::Discard => {
            rows.next().map_err(sql_error)?;
            Ok(0)
        }
        Execute::Many => unreachable!(),
    }
}

/// # Safety
/// The caller roots a connection, SQL string and parameters of the specified mode.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_sqlite_execute(
    db: *const Object,
    sql: *const Str,
    params: *const Word,
    mode: Execute,
) -> Word {
    // SAFETY: no SQLite callback can invoke user code. Rows own their contents
    // before the statement is advanced or reset.
    let result = unsafe {
        object(db)
            .0
            .with(|s| execute(connection(s)?, &*sql, params, mode))
    };
    finish(result, 0)
}
