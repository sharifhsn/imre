//! Native POSIX credential conversion and process-local system calls.
use crate::Word;

use super::{Int, checked, finish};
use crate::objects::exceptions::{Error, Kind, Result};
use num_bigint::Sign;
use num_traits::ToPrimitive;

/// The argument converter first tries a signed long. CPython distinguishes
/// truncation there from a value too large for an unsigned long.
pub(crate) fn credential_id(value: &Int, group: bool) -> Result<u64> {
    let label = if group { "gid" } else { "uid" };
    let max = if group {
        libc::gid_t::MAX as u64
    } else {
        libc::uid_t::MAX as u64
    };
    let signed = value.as_small().or_else(|| value.big().to_i64());
    let under = || Error::new(Kind::OverflowError, format!("{label} is less than minimum"));
    let over = || {
        Error::new(
            Kind::OverflowError,
            format!("{label} is greater than maximum"),
        )
    };
    let raw = if let Some(value) = signed.and_then(|n| libc::c_long::try_from(n).ok()) {
        if value == -1 {
            max
        } else {
            u64::try_from(value)
                .ok()
                .filter(|n| *n <= max)
                .ok_or_else(under)?
        }
    } else {
        let n = value.big();
        if n.sign() == Sign::Minus {
            return Err(under());
        }
        n.to_u64().filter(|n| *n < max).ok_or_else(over)?
    };
    Ok(raw)
}

/// Convert the integer index before any later credential argument is converted.
#[unsafe(no_mangle)]
pub extern "C" fn imre_os_credential_id(word: Word, group: i32) -> Word {
    // SAFETY: the caller owns the checked Python integer until conversion finishes.
    let value = unsafe { Int::borrow(word) };
    finish(
        credential_id(&value, group != 0).map(|raw| Int::from_usize(raw as usize).into_raw()),
        0,
    )
}

fn result_id(raw: u64, max: u64) -> Int {
    if raw == max {
        Int::small(-1).unwrap()
    } else {
        Int::from_usize(raw as usize)
    }
}

macro_rules! getter {
    ($name:ident, $sys:ident, $id:ty) => {
        /// WASI has no users or groups, so the getter raises OSError(ENOSYS)
        /// there rather than report an identity a program could act on.
        pub(crate) fn $sys() -> Result<Int> {
            #[cfg(target_os = "wasi")]
            return Err(super::errno_error(std::io::Error::from_raw_os_error(
                libc::ENOSYS,
            )));
            // SAFETY: POSIX identity getters take no arguments and cannot fail.
            #[cfg(not(target_os = "wasi"))]
            Ok(result_id(unsafe { libc::$sys() } as u64, <$id>::MAX as u64))
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $name() -> Word {
            finish($sys().map(Int::into_raw), 0)
        }
    };
}
getter!(imre_os_getuid, getuid, libc::uid_t);
getter!(imre_os_geteuid, geteuid, libc::uid_t);
getter!(imre_os_getgid, getgid, libc::gid_t);
getter!(imre_os_getegid, getegid, libc::gid_t);

/// Read the supplementary groups of the current process, preserving the kernel's order.
pub(crate) fn getgroups() -> Result<Vec<Int>> {
    // SAFETY: a zero-sized query accepts a null buffer.
    let count = checked(unsafe { libc::getgroups(0, std::ptr::null_mut()) })?;
    if count == 0 {
        return Ok(Vec::new());
    }
    let mut groups = Vec::new();
    groups
        .try_reserve_exact(count as usize)
        .map_err(|_| Error::memory_error())?;
    groups.resize(count as usize, 0);
    // SAFETY: the kernel can fill at most count gid_t entries in the live buffer.
    let filled = checked(unsafe { libc::getgroups(count, groups.as_mut_ptr()) })?;
    Ok(groups
        .into_iter()
        .take(filled as usize)
        .map(|gid| result_id(gid as u64, libc::gid_t::MAX as u64))
        .collect())
}

pub(crate) fn max_groups() -> usize {
    unsafe extern "C" {
        fn imre_platform_max_groups() -> usize;
    }
    // SAFETY: this function returns the limit from the target's C headers.
    unsafe { imre_platform_max_groups() }
}

pub(crate) fn setgroups(groups: &[libc::gid_t]) -> Result<()> {
    // SAFETY: groups provides the requested number of contiguous gid_t values.
    checked(unsafe { libc::setgroups(groups.len() as _, groups.as_ptr()) })?;
    Ok(())
}

macro_rules! setter {
    ($name:ident, $sys:ident, $id:ty, $($arg:ident),+) => {
        pub(crate) fn $sys($($arg: $id),+) -> Result<()> {
            // SAFETY: the kernel accepts integer IDs and checks the caller's privileges.
            checked(unsafe { libc::$sys($($arg),+) }).map(|_| ())
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $name($($arg: Word),+) {
            // The typed converter supplies tagged, range-checked uid_t/gid_t values.
            finish($sys($(($arg >> 1) as $id),+), ());
        }
    };
}
setter!(imre_os_setuid, setuid, libc::uid_t, id);
setter!(imre_os_seteuid, seteuid, libc::uid_t, id);
setter!(imre_os_setgid, setgid, libc::gid_t, id);
setter!(imre_os_setegid, setegid, libc::gid_t, id);
setter!(imre_os_setreuid, setreuid, libc::uid_t, real, effective);
setter!(imre_os_setregid, setregid, libc::gid_t, real, effective);

#[cfg(target_os = "linux")]
pub(crate) use saved::{getresgid, getresuid, setresgid, setresuid};

#[cfg(target_os = "linux")]
mod saved {
    use super::*;

    macro_rules! getter3 {
        ($name:ident, $sys:ident, $id:ty) => {
            pub(crate) fn $sys() -> Result<[Int; 3]> {
                let (mut real, mut effective, mut saved) = (0, 0, 0);
                // SAFETY: all three ID slots live across the syscall.
                checked(unsafe { libc::$sys(&mut real, &mut effective, &mut saved) })?;
                Ok([real, effective, saved].map(|id| result_id(id as u64, <$id>::MAX as u64)))
            }

            /// # Safety
            /// The caller owns three writable tuple slots.
            #[unsafe(no_mangle)]
            pub unsafe extern "C" fn $name(out: *mut Word) {
                finish(
                    $sys().map(|ids| {
                        for (i, id) in ids.into_iter().enumerate() {
                            // SAFETY: the caller owns all three slots.
                            unsafe { out.add(i).write(id.into_raw()) };
                        }
                    }),
                    (),
                );
            }
        };
    }
    getter3!(imre_os_getresuid, getresuid, libc::uid_t);
    getter3!(imre_os_getresgid, getresgid, libc::gid_t);
    setter!(
        imre_os_setresuid,
        setresuid,
        libc::uid_t,
        real,
        effective,
        saved
    );
    setter!(
        imre_os_setresgid,
        setresgid,
        libc::gid_t,
        real,
        effective,
        saved
    );
}
