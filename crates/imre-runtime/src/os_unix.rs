//! `std::os::unix` for the runtime.
//!
//! Unix targets re-export std. On WASI the same paths offer the extension
//! traits the runtime uses, built on `std::os::wasi`. Values WASI does not
//! model are synthesized the way CPython's WASI build reports them: uid and
//! gid 0, permission bits derived from the read-only flag, and mode/flag
//! setters that are accepted and ignored.

#[cfg(unix)]
pub(crate) use std::os::unix::{ffi, fs};

#[cfg(unix)]
pub(crate) mod process {
    use std::os::fd::{AsRawFd, OwnedFd, RawFd};
    pub(crate) use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::Stdio;

    pub(crate) fn stdio_from_fd(fd: OwnedFd) -> Stdio {
        Stdio::from(fd)
    }

    pub(crate) fn child_pipe_fd(pipe: &impl AsRawFd) -> RawFd {
        pipe.as_raw_fd()
    }
}

/// WASI cannot start processes: std's `Command::spawn` reports
/// `Unsupported`, which the runtime raises as `OSError`. The Unix options a
/// command carries are therefore accepted and never used.
#[cfg(target_os = "wasi")]
pub(crate) mod process {
    use std::io;
    use std::os::fd::{OwnedFd, RawFd};
    use std::process::{Command, ExitStatus, Stdio};

    /// The command never starts, so its streams are never used.
    pub(crate) fn stdio_from_fd(fd: OwnedFd) -> Stdio {
        drop(fd);
        Stdio::null()
    }

    /// Only a running child has pipes, and WASI never has one.
    pub(crate) fn child_pipe_fd<T>(_pipe: &T) -> RawFd {
        unreachable!("WASI has no child processes")
    }

    pub(crate) trait CommandExt {
        /// # Safety
        /// Same contract as `std::os::unix::process::CommandExt::pre_exec`.
        unsafe fn pre_exec<F>(&mut self, f: F) -> &mut Command
        where
            F: FnMut() -> io::Result<()> + Send + Sync + 'static;
    }

    impl CommandExt for Command {
        unsafe fn pre_exec<F>(&mut self, _f: F) -> &mut Command
        where
            F: FnMut() -> io::Result<()> + Send + Sync + 'static,
        {
            self
        }
    }

    pub(crate) trait ExitStatusExt {
        fn from_raw(raw: i32) -> Self;
        fn signal(&self) -> Option<i32>;
        fn stopped_signal(&self) -> Option<i32>;
    }

    impl ExitStatusExt for ExitStatus {
        /// Only the success status can be built: wait statuses come from
        /// `waitpid`, which has no child to report on WASI.
        fn from_raw(raw: i32) -> Self {
            assert_eq!(
                raw, 0,
                "WASI has no child processes to report a wait status"
            );
            ExitStatus::default()
        }
        fn signal(&self) -> Option<i32> {
            None
        }
        fn stopped_signal(&self) -> Option<i32> {
            None
        }
    }
}

#[cfg(target_os = "wasi")]
pub(crate) mod ffi {
    pub(crate) use std::os::wasi::ffi::{OsStrExt, OsStringExt};
}

#[cfg(target_os = "wasi")]
pub(crate) mod fs {
    use std::fs::{DirBuilder, FileType, Metadata, OpenOptions, Permissions};
    use std::io;
    use std::os::wasi::fs::{FileTypeExt as WasiFileType, MetadataExt as WasiMetadata};
    use std::path::Path;

    pub(crate) fn symlink(original: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
        std::os::wasi::fs::symlink_path(original, link)
    }

    fn type_bits(file_type: FileType) -> u32 {
        if file_type.is_dir() {
            0o040000
        } else if file_type.is_symlink() {
            0o120000
        } else if WasiFileType::is_block_device(&file_type) {
            0o060000
        } else if WasiFileType::is_char_device(&file_type) {
            0o020000
        } else if WasiFileType::is_socket(&file_type) {
            0o140000
        } else {
            0o100000
        }
    }

    fn permission_bits(permissions: &Permissions, dir: bool) -> u32 {
        let base = if dir { 0o755 } else { 0o644 };
        if permissions.readonly() {
            base & !0o222
        } else {
            base
        }
    }

    pub(crate) trait MetadataExt {
        fn dev(&self) -> u64;
        fn ino(&self) -> u64;
        fn mode(&self) -> u32;
        fn nlink(&self) -> u64;
        fn uid(&self) -> u32;
        fn gid(&self) -> u32;
        fn rdev(&self) -> u64;
        fn size(&self) -> u64;
        fn atime(&self) -> i64;
        fn atime_nsec(&self) -> i64;
        fn mtime(&self) -> i64;
        fn mtime_nsec(&self) -> i64;
        fn ctime(&self) -> i64;
        fn ctime_nsec(&self) -> i64;
        fn blksize(&self) -> u64;
        fn blocks(&self) -> u64;
    }

    /// Seconds and nanoseconds since the epoch; 0 when WASI has no timestamp.
    fn split(time: io::Result<std::time::SystemTime>) -> (i64, i64) {
        match time.map(|time| time.duration_since(std::time::UNIX_EPOCH)) {
            Ok(Ok(since)) => (since.as_secs() as i64, i64::from(since.subsec_nanos())),
            Ok(Err(before)) => {
                let before = before.duration();
                let nanos = i64::from(before.subsec_nanos());
                if nanos == 0 {
                    (-(before.as_secs() as i64), 0)
                } else {
                    (-(before.as_secs() as i64) - 1, 1_000_000_000 - nanos)
                }
            }
            Err(_) => (0, 0),
        }
    }

    impl MetadataExt for Metadata {
        fn dev(&self) -> u64 {
            WasiMetadata::dev(self)
        }
        fn ino(&self) -> u64 {
            WasiMetadata::ino(self)
        }
        fn mode(&self) -> u32 {
            type_bits(self.file_type()) | permission_bits(&self.permissions(), self.is_dir())
        }
        fn nlink(&self) -> u64 {
            WasiMetadata::nlink(self)
        }
        fn uid(&self) -> u32 {
            0
        }
        fn gid(&self) -> u32 {
            0
        }
        fn rdev(&self) -> u64 {
            0
        }
        fn size(&self) -> u64 {
            self.len()
        }
        fn atime(&self) -> i64 {
            split(self.accessed()).0
        }
        fn atime_nsec(&self) -> i64 {
            split(self.accessed()).1
        }
        fn mtime(&self) -> i64 {
            split(self.modified()).0
        }
        fn mtime_nsec(&self) -> i64 {
            split(self.modified()).1
        }
        fn ctime(&self) -> i64 {
            split(self.created()).0
        }
        fn ctime_nsec(&self) -> i64 {
            split(self.created()).1
        }
        fn blksize(&self) -> u64 {
            4096
        }
        fn blocks(&self) -> u64 {
            self.len().div_ceil(512)
        }
    }

    pub(crate) trait PermissionsExt {
        fn mode(&self) -> u32;
        fn set_mode(&mut self, mode: u32);
        fn from_mode(mode: u32) -> Self;
    }

    impl PermissionsExt for Permissions {
        fn mode(&self) -> u32 {
            permission_bits(self, false)
        }
        fn set_mode(&mut self, mode: u32) {
            self.set_readonly(mode & 0o222 == 0);
        }
        fn from_mode(mode: u32) -> Self {
            // Permissions has no public constructor; take a writable value
            // from the root directory and set its read-only flag.
            let mut permissions = std::fs::metadata("/")
                .or_else(|_| std::fs::metadata("."))
                .map(|metadata| metadata.permissions())
                .expect("a preopened directory");
            permissions.set_readonly(mode & 0o222 == 0);
            permissions
        }
    }

    pub(crate) trait FileTypeExt {
        fn is_block_device(&self) -> bool;
        fn is_char_device(&self) -> bool;
        fn is_fifo(&self) -> bool;
        fn is_socket(&self) -> bool;
    }

    impl FileTypeExt for FileType {
        fn is_block_device(&self) -> bool {
            WasiFileType::is_block_device(self)
        }
        fn is_char_device(&self) -> bool {
            WasiFileType::is_char_device(self)
        }
        /// WASI has no FIFOs.
        fn is_fifo(&self) -> bool {
            false
        }
        fn is_socket(&self) -> bool {
            WasiFileType::is_socket(self)
        }
    }

    /// WASI has no permission bits at creation; the mode is ignored.
    pub(crate) trait DirBuilderExt {
        fn mode(&mut self, mode: u32) -> &mut Self;
    }

    impl DirBuilderExt for DirBuilder {
        fn mode(&mut self, _mode: u32) -> &mut Self {
            self
        }
    }

    /// Creation modes and raw open flags are ignored on WASI.
    pub(crate) trait OpenOptionsExt {
        fn mode(&mut self, mode: u32) -> &mut Self;
        fn custom_flags(&mut self, flags: i32) -> &mut Self;
    }

    impl OpenOptionsExt for OpenOptions {
        fn mode(&mut self, _mode: u32) -> &mut Self {
            self
        }
        fn custom_flags(&mut self, _flags: i32) -> &mut Self {
            self
        }
    }
}
