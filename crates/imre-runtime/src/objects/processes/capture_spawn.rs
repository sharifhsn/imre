//! Fast native launch for explicit images and captured output. The caller
//! has already checked the Python arguments and opened both pipe pairs.
use super::*;
use std::mem::MaybeUninit;
use std::sync::OnceLock;

type Actions = libc::posix_spawn_file_actions_t;
type ChangeDir = unsafe extern "C" fn(*mut Actions, *const libc::c_char) -> libc::c_int;
type CloseFrom = unsafe extern "C" fn(*mut Actions, libc::c_int) -> libc::c_int;

// Keep binaries usable on older glibc. A missing extension selects the
// ordinary launch, including its existing descriptor-close implementation.
fn extensions() -> Option<(ChangeDir, CloseFrom)> {
    static EXTENSIONS: OnceLock<Option<(ChangeDir, CloseFrom)>> = OnceLock::new();
    *EXTENSIONS.get_or_init(|| {
        // SAFETY: the pointers have the named glibc file-action signatures.
        // Both must be non-null. libc remains loaded for the program lifetime.
        unsafe {
            let change = libc::dlsym(
                libc::RTLD_DEFAULT,
                c"posix_spawn_file_actions_addchdir_np".as_ptr(),
            );
            let close = libc::dlsym(
                libc::RTLD_DEFAULT,
                c"posix_spawn_file_actions_addclosefrom_np".as_ptr(),
            );
            if change.is_null() || close.is_null() {
                return None;
            }
            Some((
                std::mem::transmute::<*mut libc::c_void, ChangeDir>(change),
                std::mem::transmute::<*mut libc::c_void, CloseFrom>(close),
            ))
        }
    })
}

pub(super) fn try_spawn(
    launch: &Launch,
    cwd: Option<&CStr>,
    streams: u32,
    [out, err]: [RawFd; 2],
    attributes: &ChildAttributes,
) -> Option<libc::pid_t> {
    // Keep PATH lookup, inherited environments, custom child setup,
    // close_fds=False, and restore_signals=False on the general path.
    let env = launch.env.as_ref()?;
    if launch.search.is_some()
        || out <= 2
        || err <= 2
        || streams & ((1 << 17) | (1 << 20)) != 0
        || *attributes != ChildAttributes::default()
        || !launch_error::posix_spawn_capabilities().0
    {
        return None;
    }
    let image = launch
        .executable
        .as_ref()
        .or_else(|| launch.argv.strings.first())?;
    let (change, close) = extensions()?;
    let mut actions = MaybeUninit::<Actions>::uninit();
    let mut attrs = MaybeUninit::<libc::posix_spawnattr_t>::uninit();
    let mut defaults = MaybeUninit::<libc::sigset_t>::uninit();
    let mut pid = 0;
    // SAFETY: each successful init has one destroy on all paths. File
    // actions use only the live write ends held by the caller. They map
    // both pipes before closing all nonstandard descriptors in the child.
    // All C strings and both null-terminated arrays outlive posix_spawn,
    // which only reads argv and envp. No parent descriptor is consumed.
    unsafe {
        let actions = actions.as_mut_ptr();
        let attrs = attrs.as_mut_ptr();
        let defaults = defaults.as_mut_ptr();
        if libc::posix_spawn_file_actions_init(actions) != 0 {
            return None;
        }
        if libc::posix_spawnattr_init(attrs) != 0 {
            libc::posix_spawn_file_actions_destroy(actions);
            return None;
        }
        let started = libc::posix_spawn_file_actions_adddup2(actions, out, 1) == 0
            && libc::posix_spawn_file_actions_adddup2(actions, err, 2) == 0
            && cwd.is_none_or(|dir| change(actions, dir.as_ptr()) == 0)
            && close(actions, 3) == 0
            && libc::sigemptyset(defaults) == 0
            && libc::sigaddset(defaults, libc::SIGPIPE) == 0
            && libc::sigaddset(defaults, libc::SIGXFSZ) == 0
            && libc::posix_spawnattr_setsigdefault(attrs, defaults) == 0
            && libc::posix_spawnattr_setflags(attrs, libc::POSIX_SPAWN_SETSIGDEF as _) == 0
            && libc::posix_spawn(
                &mut pid,
                image.as_ptr(),
                actions,
                attrs,
                launch.argv.pointers.as_ptr().cast(),
                env.pointers.as_ptr().cast(),
            ) == 0;
        libc::posix_spawnattr_destroy(attrs);
        libc::posix_spawn_file_actions_destroy(actions);
        // glibc with closefrom reports a setup or exec failure before the
        // requested image runs. The general path identifies the failing
        // filename and preserves the original exception. Never retry a PID.
        started.then_some(pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch() -> Launch {
        let argv = ["/bin/sh", "-c", "printf '%s' \"$ITEM\"; pwd >&2; exit 9"]
            .map(|s| CString::new(s).unwrap());
        let Ok(mut launch) = Launch::new(argv.to_vec(), None) else {
            panic!("could not build the test command")
        };
        let Ok(env) = CStrings::new(vec![CString::new("ITEM=captured").unwrap()]) else {
            panic!("could not build the test environment")
        };
        launch.env = Some(env);
        launch
    }

    #[test]
    fn explicit_capture_owns_both_streams_and_reports_failure_before_exec() {
        if extensions().is_none() || !launch_error::posix_spawn_capabilities().0 {
            return;
        }
        let (mut stdout, left) = io::pipe().unwrap();
        let (mut stderr, right) = io::pipe().unwrap();
        let fds = [left.as_raw_fd(), right.as_raw_fd()];
        let attrs = ChildAttributes::default();
        let mut launch = launch();
        assert!(try_spawn(&launch, Some(c"/dev/null/subdir"), 17, fds, &attrs).is_none());
        let pid = try_spawn(&launch, Some(c"/"), 17, fds, &attrs).unwrap();
        drop((left, right));
        let mut out = String::new();
        let mut err = String::new();
        stdout.read_to_string(&mut out).unwrap();
        stderr.read_to_string(&mut err).unwrap();
        let mut status = 0;
        // SAFETY: only this test owns the returned PID. The wait stores one status.
        assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
        assert_eq!(ExitStatus::from_raw(status).code(), Some(9));
        assert_eq!(out, "captured");
        assert_eq!(err, "/\n");
        launch.env = None;
        assert!(try_spawn(&launch, None, 17, fds, &attrs).is_none());
    }

    #[test]
    fn custom_child_options_stay_on_the_general_path() {
        let launch = launch();
        let (_a, b) = io::pipe().unwrap();
        let (_c, d) = io::pipe().unwrap();
        let fds = [b.as_raw_fd(), d.as_raw_fd()];
        for bit in [17, 20] {
            assert!(
                try_spawn(
                    &launch,
                    None,
                    17 | (1 << bit),
                    fds,
                    &ChildAttributes::default()
                )
                .is_none()
            );
        }
        for attributes in [
            ChildAttributes {
                new_session: true,
                ..Default::default()
            },
            ChildAttributes {
                mask: Some(0o077),
                ..Default::default()
            },
            ChildAttributes {
                keep: vec![fds[0]],
                ..Default::default()
            },
        ] {
            assert!(try_spawn(&launch, None, 17, fds, &attributes).is_none());
        }
    }
}
