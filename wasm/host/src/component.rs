//! WASI 0.2 components under imre-host: wasmtime-wasi's p2 interfaces plus
//! `imre:host/process` (wit/process.wit), which gives the guest real child
//! processes with their pipes as wasi:io streams. Processes stay disabled
//! (every spawn returns `unsupported`) unless the host runs with
//! `--allow-process`.

use std::os::fd::OwnedFd;
use std::os::unix::process::ExitStatusExt;
use std::process::{ExitCode, Stdio as StdStdio};

use wasmtime::component::{Component, HasSelf, Linker, Resource, ResourceTable};
use wasmtime::{Engine, Result, Store};
use wasmtime_wasi::p2::pipe::{AsyncReadStream, AsyncWriteStream};
use wasmtime_wasi::p2::{DynInputStream, DynOutputStream, DynPollable, Pollable, subscribe};
use wasmtime_wasi::{I32Exit, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

wasmtime::component::bindgen!({
    path: "wit",
    world: "imre:host/host",
    imports: { default: trappable },
    require_store_data_send: true,
    with: {
        "wasi:io": wasmtime_wasi_io::bindings::wasi::io,
        "imre:host/process.child": Child,
    },
});

use imre::host::process::{self, ErrorCode, ExitStatus, SpawnOptions, Stdio};

/// Bytes a stdin pipe may buffer before `check-write` reports no room.
const WRITE_BUDGET: usize = 64 * 1024;

pub struct Child {
    process: tokio::process::Child,
    pid: u32,
    stdin: Option<DynOutputStream>,
    stdout: Option<DynInputStream>,
    stderr: Option<DynInputStream>,
    status: Option<ExitStatus>,
}

fn exit_status(status: std::process::ExitStatus) -> ExitStatus {
    match (status.code(), status.signal()) {
        (Some(code), _) => ExitStatus::Exited(code),
        (None, Some(signal)) => ExitStatus::Signaled(signal),
        (None, None) => ExitStatus::Exited(-1),
    }
}

fn error_code(error: &std::io::Error) -> ErrorCode {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::NotFound => ErrorCode::NotFound,
        ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
        ErrorKind::InvalidInput => ErrorCode::Invalid,
        _ => ErrorCode::Other,
    }
}

#[wasmtime_wasi_io::async_trait]
impl Pollable for Child {
    async fn ready(&mut self) {
        if self.status.is_none()
            && let Ok(status) = self.process.wait().await
        {
            self.status = Some(exit_status(status));
        }
    }
}

pub struct Host {
    ctx: WasiCtx,
    table: ResourceTable,
    allow_process: bool,
}

impl WasiView for Host {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.ctx,
            table: &mut self.table,
        }
    }
}

impl Host {
    fn spawn_child(&mut self, options: SpawnOptions) -> std::result::Result<Child, ErrorCode> {
        let Some((program, args)) = options.argv.split_first() else {
            return Err(ErrorCode::Invalid);
        };
        let mut command = tokio::process::Command::new(program);
        command.args(args).kill_on_drop(false);
        if let Some(env) = &options.env {
            command.env_clear().envs(env.iter().map(|(k, v)| (k, v)));
        }
        if let Some(cwd) = &options.cwd {
            command.current_dir(cwd);
        }
        let plain = |mode: Stdio| match mode {
            Stdio::Inherit => StdStdio::inherit(),
            Stdio::Pipe => StdStdio::piped(),
            Stdio::Null | Stdio::Stdout => StdStdio::null(),
        };
        command.stdin(plain(options.stdin));
        // stderr=stdout shares one pipe (or the stdout destination).
        let mut merged = None;
        match (options.stdout, options.stderr) {
            (_, Stdio::Stdout) if options.stdout == Stdio::Pipe => {
                let (reader, writer) = std::io::pipe().map_err(|e| error_code(&e))?;
                let copy = writer.try_clone().map_err(|e| error_code(&e))?;
                command.stdout(writer).stderr(copy);
                merged = Some(reader);
            }
            (Stdio::Stdout, _) => return Err(ErrorCode::Invalid),
            (stdout, Stdio::Stdout) => {
                command.stdout(plain(stdout)).stderr(plain(stdout));
            }
            (stdout, stderr) => {
                command.stdout(plain(stdout)).stderr(plain(stderr));
            }
        }
        // tokio's child reaper and pipes need its runtime.
        let mut process = wasmtime_wasi::runtime::in_tokio(async { command.spawn() })
            .map_err(|e| error_code(&e))?;
        let pid = process.id().unwrap_or(0);
        let stdin = process
            .stdin
            .take()
            .map(|w| Box::new(AsyncWriteStream::new(WRITE_BUDGET, w)) as DynOutputStream);
        let stdout = match merged {
            Some(reader) => {
                let receiver = wasmtime_wasi::runtime::in_tokio(async {
                    tokio::net::unix::pipe::Receiver::from_owned_fd(OwnedFd::from(reader))
                })
                .map_err(|e| error_code(&e))?;
                Some(Box::new(AsyncReadStream::new(receiver)) as DynInputStream)
            }
            None => process
                .stdout
                .take()
                .map(|r| Box::new(AsyncReadStream::new(r)) as DynInputStream),
        };
        let stderr = process
            .stderr
            .take()
            .map(|r| Box::new(AsyncReadStream::new(r)) as DynInputStream);
        Ok(Child {
            process,
            pid,
            stdin,
            stdout,
            stderr,
            status: None,
        })
    }
}

impl process::Host for Host {
    fn spawn(&mut self, options: SpawnOptions) -> Result<std::result::Result<Resource<Child>, ErrorCode>> {
        if !self.allow_process {
            return Ok(Err(ErrorCode::Unsupported));
        }
        match self.spawn_child(options) {
            Ok(child) => Ok(Ok(self.table.push(child)?)),
            Err(code) => Ok(Err(code)),
        }
    }
}

impl process::HostChild for Host {
    fn pid(&mut self, child: Resource<Child>) -> Result<u32> {
        Ok(self.table.get(&child)?.pid)
    }

    fn take_stdin(&mut self, child: Resource<Child>) -> Result<Option<Resource<DynOutputStream>>> {
        match self.table.get_mut(&child)?.stdin.take() {
            Some(stream) => Ok(Some(self.table.push(stream)?)),
            None => Ok(None),
        }
    }

    fn take_stdout(&mut self, child: Resource<Child>) -> Result<Option<Resource<DynInputStream>>> {
        match self.table.get_mut(&child)?.stdout.take() {
            Some(stream) => Ok(Some(self.table.push(stream)?)),
            None => Ok(None),
        }
    }

    fn take_stderr(&mut self, child: Resource<Child>) -> Result<Option<Resource<DynInputStream>>> {
        match self.table.get_mut(&child)?.stderr.take() {
            Some(stream) => Ok(Some(self.table.push(stream)?)),
            None => Ok(None),
        }
    }

    fn subscribe(&mut self, child: Resource<Child>) -> Result<Resource<DynPollable>> {
        subscribe(&mut self.table, child)
    }

    fn try_wait(
        &mut self,
        child: Resource<Child>,
    ) -> Result<std::result::Result<Option<ExitStatus>, ErrorCode>> {
        let child = self.table.get_mut(&child)?;
        if child.status.is_none() {
            match child.process.try_wait() {
                Ok(Some(status)) => child.status = Some(exit_status(status)),
                Ok(None) => {}
                Err(error) => return Ok(Err(error_code(&error))),
            }
        }
        Ok(Ok(child.status))
    }

    fn wait(&mut self, child: Resource<Child>) -> Result<std::result::Result<ExitStatus, ErrorCode>> {
        let child = self.table.get_mut(&child)?;
        if let Some(status) = child.status {
            return Ok(Ok(status));
        }
        match wasmtime_wasi::runtime::in_tokio(child.process.wait()) {
            Ok(status) => {
                let status = exit_status(status);
                child.status = Some(status);
                Ok(Ok(status))
            }
            Err(error) => Ok(Err(error_code(&error))),
        }
    }

    fn kill(&mut self, child: Resource<Child>, signal: i32) -> Result<std::result::Result<(), ErrorCode>> {
        let child = self.table.get_mut(&child)?;
        // Once reaped, the pid may belong to another process.
        if child.status.is_some() || child.process.try_wait().ok().flatten().is_some() {
            return Ok(Err(ErrorCode::NoSuchProcess));
        }
        // SAFETY: plain syscall on the child's still-unreaped pid.
        if unsafe { libc::kill(child.pid as libc::pid_t, signal) } != 0 {
            return Ok(Err(error_code(&std::io::Error::last_os_error())));
        }
        Ok(Ok(()))
    }

    fn drop(&mut self, child: Resource<Child>) -> Result<()> {
        // The child keeps running, as with a dropped Popen; tokio reaps it.
        self.table.delete(child)?;
        Ok(())
    }
}

pub struct Options<'a> {
    pub module_path: &'a str,
    pub args: &'a [String],
    pub envs: &'a [(String, String)],
    pub dirs: &'a [String],
    pub allow_process: bool,
    pub network: bool,
}

/// Run a WASI 0.2 command component.
pub fn run(engine: &Engine, bytes: &[u8], options: Options<'_>) -> Result<ExitCode> {
    let component = Component::new(engine, bytes)?;
    let mut linker: Linker<Host> = Linker::new(engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
    process::add_to_linker::<Host, HasSelf<Host>>(&mut linker, |host| host)?;

    let mut wasi = WasiCtxBuilder::new();
    wasi.inherit_stdio()
        .arg(options.module_path)
        .args(options.args)
        .envs(options.envs);
    if options.network {
        wasi.inherit_network().allow_ip_name_lookup(true);
    }
    for dir in options.dirs {
        let (host, guest) = dir.split_once("::").unwrap_or((dir, dir));
        wasi.preopened_dir(host, guest, wasmtime_wasi::FsPerms::ReadWrite)?;
    }
    let host = Host {
        ctx: wasi.build(),
        table: ResourceTable::new(),
        allow_process: options.allow_process,
    };
    let mut store = Store::new(engine, host);
    let command =
        wasmtime_wasi::p2::bindings::sync::Command::instantiate(&mut store, &component, &linker)?;
    match command.wasi_cli_run().call_run(&mut store) {
        Ok(Ok(())) => Ok(ExitCode::SUCCESS),
        Ok(Err(())) => Ok(ExitCode::from(1)),
        Err(error) => match error.downcast_ref::<I32Exit>() {
            Some(I32Exit(code)) => Ok(ExitCode::from(*code as u8)),
            None => Err(error),
        },
    }
}
