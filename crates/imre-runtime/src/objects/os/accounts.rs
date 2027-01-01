//! Reentrant POSIX account lookups. Path expansion only copies the
//! directory. Fixed struct sequences acquire all their fields together.
use super::{Error, Int, Kind, Result, Str, StrOwner, Word, credentials};
use crate::objects::{
    StrEncoder,
    exceptions::push_string_repr,
    records::{RecordDescriptor, imre_record_try_new},
};
use std::ffi::{CStr, CString};
use std::ptr;

enum Query<'a> {
    Uid(libc::uid_t),
    Name(&'a [u8]),
}

/// Never let pointers into the temporary NSS buffer escape the lookup.
fn lookup<T>(query: Query<'_>, read: impl FnOnce(&libc::passwd) -> Result<T>) -> Result<Option<T>> {
    let (uid, name) = match query {
        Query::Uid(id) => (id, None),
        Query::Name(key) => (0, Some(key)),
    };
    let name = name
        .map(CString::new)
        .transpose()
        .map_err(|_| Error::new(Kind::ValueError, "embedded null byte"))?;
    let mut buffer = Vec::<libc::c_char>::new();
    let mut size = 1024;
    loop {
        buffer
            .try_reserve_exact(size)
            .map_err(|_| Error::allocation())?;
        let mut record = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut result = ptr::null_mut();
        // SAFETY: the record and result are writable, the buffer has at
        // least size bytes of capacity, and the optional name is terminated.
        let status = unsafe {
            match &name {
                Some(name) => libc::getpwnam_r(
                    name.as_ptr(),
                    record.as_mut_ptr(),
                    buffer.as_mut_ptr(),
                    size,
                    &mut result,
                ),
                None => libc::getpwuid_r(
                    uid,
                    record.as_mut_ptr(),
                    buffer.as_mut_ptr(),
                    size,
                    &mut result,
                ),
            }
        };
        if status == libc::ERANGE {
            size = size.checked_mul(2).ok_or_else(Error::allocation)?;
            continue;
        }
        if status != 0 || result.is_null() {
            return Ok(None);
        }
        // SAFETY: the returned record is initialized and all referenced
        // strings remain valid while this buffer lives.
        return read(unsafe { &*result }).map(Some);
    }
}

pub(in crate::objects) fn account_home(name: Option<&[u8]>) -> Result<Option<Vec<u8>>> {
    // SAFETY: getuid has no preconditions.
    let query = name.map_or_else(|| Query::Uid(unsafe { libc::getuid() }), Query::Name);
    lookup(query, |entry| {
        if entry.pw_dir.is_null() {
            return Ok(None);
        }
        // SAFETY: the directory is a terminated string in the live buffer.
        Ok(Some(
            unsafe { CStr::from_ptr(entry.pw_dir) }.to_bytes().to_vec(),
        ))
    })
    .map(Option::flatten)
}

struct Account {
    text: [StrOwner; 5],
    uid: Int,
    gid: Int,
}

fn find(query: Query<'_>) -> Result<Option<Account>> {
    lookup(query, |p| {
        let codec = crate::sys::filesystem_codec()?;
        let [name, password, gecos, home, shell] =
            [p.pw_name, p.pw_passwd, p.pw_gecos, p.pw_dir, p.pw_shell].map(|field| {
                let bytes = if field.is_null() {
                    &[][..]
                } else {
                    // SAFETY: the lookup roots each present terminated field.
                    unsafe { CStr::from_ptr(field) }.to_bytes()
                };
                codec
                    .decode(bytes, Some(crate::sys::FILESYSTEM_ERRORS))
                    .map(|text| StrOwner::new(Str::from(text.as_str())))
            });
        Ok(Account {
            text: [name?, password?, gecos?, home?, shell?],
            uid: credentials::result_id(p.pw_uid as u64, libc::uid_t::MAX as u64),
            gid: credentials::result_id(p.pw_gid as u64, libc::gid_t::MAX as u64),
        })
    })
}

/// # Safety
/// The descriptor contains exactly the seven fields of pwd.struct_passwd.
unsafe fn pack(found: Result<Account>, layout: *const RecordDescriptor) -> *mut Word {
    let entry = match found {
        Ok(entry) => entry,
        Err(err) => return err.returning(ptr::null_mut()),
    };
    // SAFETY: layout describes the compiler-provided constant descriptor.
    let row = unsafe { imre_record_try_new(layout) };
    if row.is_null() {
        return row;
    }
    let [name, password, gecos, home, shell] = entry.text;
    let fields = [
        StrOwner::into_raw(name) as Word,
        StrOwner::into_raw(password) as Word,
        entry.uid.into_raw(),
        entry.gid.into_raw(),
        StrOwner::into_raw(gecos) as Word,
        StrOwner::into_raw(home) as Word,
        StrOwner::into_raw(shell) as Word,
    ];
    // SAFETY: the fresh record takes ownership of all seven scalar fields.
    unsafe { row.cast::<[Word; 7]>().write(fields) };
    row
}

/// # Safety
/// The integer is rooted. The compiler supplies the permanent account layout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_pwd_getpwuid(
    word: Word,
    layout: *const RecordDescriptor,
) -> *mut Word {
    // SAFETY: the integer is live throughout the conversion.
    let id = unsafe { Int::borrow(word) };
    let found = (|| {
        // CPython 3.14 translates out-of-range IDs into a bare lookup miss.
        let raw = credentials::credential_id(&id, false)
            .map_err(|_| Error::string_key(Str::from("getpwuid(): uid not found")))?;
        let max = libc::uid_t::MAX as u64;
        find(Query::Uid(raw as libc::uid_t))?.ok_or_else(|| {
            let n = if raw == max { -1 } else { raw as i64 };
            Error::string_key(Str::from(
                format!("getpwuid(): uid not found: {n}").as_str(),
            ))
        })
    })();
    // SAFETY: the caller provides the exact descriptor.
    unsafe { pack(found, layout) }
}

/// # Safety
/// The name is rooted. The compiler supplies the permanent account layout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_pwd_getpwnam(
    value: *const Str,
    layout: *const RecordDescriptor,
) -> *mut Word {
    // SAFETY: the caller keeps the spelling live for this lookup.
    let name = unsafe { (&*value).as_str() };
    let found = (|| {
        let key = StrEncoder::Registered(crate::sys::filesystem_codec()?)
            .encode_str(name, crate::sys::FILESYSTEM_ERRORS)?;
        find(Query::Name(&key))?.ok_or_else(|| {
            let mut message = String::from("getpwnam(): name not found: ");
            push_string_repr(name, &mut message);
            Error::string_key(Str::from(message.as_str()))
        })
    })();
    // SAFETY: the caller provides the exact descriptor.
    unsafe { pack(found, layout) }
}
