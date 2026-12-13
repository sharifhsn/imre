//! getrandom 0.3 knows only WASI 0.1 and 0.2. The wasip3 build
//! (wasm/coop/build-runtime.sh) passes `--cfg getrandom_backend="custom"`,
//! and this hook fills the buffer from wasi-libc's `getentropy`.

unsafe extern "C" {
    fn getentropy(buffer: *mut core::ffi::c_void, length: usize) -> core::ffi::c_int;
}

/// # Safety
/// getrandom calls this with a writable buffer of `len` bytes.
#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(
    dest: *mut u8,
    len: usize,
) -> Result<(), getrandom::Error> {
    // getentropy fills at most 256 bytes per call.
    let mut done = 0;
    while done < len {
        let n = (len - done).min(256);
        // SAFETY: dest[done..done + n] lies within the caller's buffer.
        if unsafe { getentropy(dest.add(done).cast(), n) } != 0 {
            return Err(getrandom::Error::UNSUPPORTED);
        }
        done += n;
    }
    Ok(())
}
