//! Host information for Python's platform module.

use std::sync::LazyLock;

use crate::{Str, StrOwner};

fn text(value: &str) -> *const Str {
    StrOwner::into_raw(StrOwner::new(Str::new(value)))
}

static HOST: LazyLock<rustix::system::Uname> = LazyLock::new(rustix::system::uname);

macro_rules! uname_field {
    ($name:ident, $field:ident) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name() -> *const Str {
            text(&HOST.$field().to_string_lossy())
        }
    };
}

uname_field!(imre_platform_machine, machine);
uname_field!(imre_platform_release, release);
uname_field!(imre_platform_system, sysname);
uname_field!(imre_platform_version, version);

#[unsafe(no_mangle)]
pub extern "C" fn imre_platform_libc_name() -> *const Str {
    text(if cfg!(all(target_os = "linux", target_env = "gnu")) {
        "glibc"
    } else {
        ""
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_platform_libc_version() -> *const Str {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: glibc returns a permanent NUL-terminated version string.
        let version = unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) };
        text(version.to_str().unwrap_or_default())
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    text("")
}

#[cfg(target_os = "macos")]
static MAC_RELEASE: LazyLock<String> = LazyLock::new(|| {
    let mut buffer = [0_u8; 64];
    let mut len = buffer.len();
    // SAFETY: sysctlbyname writes at most len bytes to buffer and reads a C string key.
    let status = unsafe {
        libc::sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return String::new();
    }
    std::ffi::CStr::from_bytes_until_nul(&buffer)
        .ok()
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned()
});

#[unsafe(no_mangle)]
pub extern "C" fn imre_platform_mac_release() -> *const Str {
    #[cfg(target_os = "macos")]
    {
        text(&MAC_RELEASE)
    }
    #[cfg(not(target_os = "macos"))]
    text("")
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_platform_mac_machine() -> *const Str {
    #[cfg(target_os = "macos")]
    if !MAC_RELEASE.is_empty() {
        return imre_platform_machine();
    }
    text("")
}
