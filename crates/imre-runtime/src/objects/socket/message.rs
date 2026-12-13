//! Native ancillary payload layout.
use super::{Error, Kind, Result};
use crate::Word;

const SOCKLEN_LIMIT: usize = i32::MAX as usize;
// SAFETY: CMSG_LEN only computes a layout size for this constant payload length.
const HEADER_LEN: usize = unsafe { libc::CMSG_LEN(0) as usize };
// SAFETY: CMSG_SPACE only computes a layout size for this constant payload length.
const PADDED_MIN: usize = unsafe { libc::CMSG_SPACE(1) as usize };

fn cmsg_len(size: usize) -> Result<usize> {
    if size > SOCKLEN_LIMIT - HEADER_LEN {
        return Err(Error::new(
            Kind::OverflowError,
            "CMSG_LEN() argument out of range",
        ));
    }
    // SAFETY: the bound above accounts for the header and prevents integer overflow.
    Ok(unsafe { libc::CMSG_LEN(size as u32) } as usize)
}

fn cmsg_space(size: usize) -> Result<usize> {
    if size > SOCKLEN_LIMIT - PADDED_MIN {
        return Err(Error::new(
            Kind::OverflowError,
            "CMSG_SPACE() argument out of range",
        ));
    }
    // SAFETY: the bound above also allows for padding before and after the payload.
    Ok(unsafe { libc::CMSG_SPACE(size as u32) } as usize)
}

/// Size a Python ancillary payload using the checked socket ABI.
fn control_size(length: isize, padded: bool) -> Result<usize> {
    let size = usize::try_from(length).map_err(|_| {
        let name = if padded { "CMSG_SPACE" } else { "CMSG_LEN" };
        Error::new(
            Kind::OverflowError,
            format!("{name}() argument out of range"),
        )
    })?;
    if padded {
        cmsg_space(size)
    } else {
        cmsg_len(size)
    }
}

/// # Safety
/// The caller keeps the Python integer word alive for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_socket_control_size(length: Word, padded: bool) -> Word {
    // SAFETY: the input word is rooted by the typed caller.
    let integer = unsafe { super::Int::borrow(length) };
    let result = crate::signed_index(&integer)
        .ok_or_else(|| {
            Error::new(
                Kind::OverflowError,
                "Python int too large to convert to C ssize_t",
            )
        })
        .and_then(|n| control_size(n, padded))
        .map(|n| super::word(n as i32));
    super::finish(result, super::word(0))
}
