use crate::bridge::{HostBridge, HostOfd};
use enumset::EnumSet;
use pronto_cli::proto::{
    self, concat, entries, handle_from, ARM_TIMER, AWAIT_TICK, CLOSE_FILE, DATA, DIR, ENTRIES,
    ERROR, LIST, OPEN_READ, READ_FILE, READ_STDIN, STAT_FOLLOW, STDERR, STDIN, STDOUT,
    TEMP_CREATE, WRITE_FILE,
};
use std::cell::RefCell;
use std::convert::Infallible;
use std::ffi::{CStr, CString};
use std::fmt;
use std::future::Future;
use std::io::SeekFrom;
use std::ops::RangeInclusive;
use std::pin::{pin, Pin};
use std::rc::Rc;
use std::task::Poll;
use std::time::{Duration, Instant};
use yash_env::io::Fd;
use yash_env::job::{Pid, ProcessState};
use yash_env::path::{Path, PathBuf};
use yash_env::semantics::ExitStatus;
use yash_env::signal;
use yash_env::str::UnixString;
use yash_env::system::concurrency::{Concurrent, ReadAll, Select, Sleep, WaitForSignals, WriteAll};
use yash_env::system::r#virtual::{
    Executor as VirtualExecutor, FileBody, FileSystem, Inode, VirtualSystem,
};
use yash_env::system::resource::{GetRlimit, LimitPair, Resource, SetRlimit};
use yash_env::system::{
    CaughtSignals, Chdir, ChildProcessStarter, Clock, Close, CpuTimes, Dir, Disposition, Dup,
    Errno, Exec, Exit, Fcntl, FdFlag, Fork, Fstat, GetCwd, GetPid, GetPw, GetSigaction, GetUid,
    Gid, IsExecutableFile, Isatty, Mode, OfdAccess, Open, OpenFlag, Pipe, Read, Result, Seek,
    SendSignal, SetPgid, ShellPath, Sigaction, Sigmask, SigmaskOp, Signals, Sysconf, TcGetPgrp,
    TcSetPgrp, Times, Uid, Umask, Wait, Write,
};
use yash_env::trap::SignalSystem;
use yash_executor::Executor;

#[derive(Clone, Debug)]
pub struct WasmExec(pub Executor<'static>);

impl VirtualExecutor for WasmExec {
    fn spawn(
        &self,
        task: Pin<Box<dyn Future<Output = ()>>>,
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        // Single-threaded Wasm guest: no cross-thread waker exists.
        unsafe { self.0.spawn_pinned(task) };
        Ok(())
    }
}

#[derive(Clone)]
pub struct ProntoSystem {
    pub inner: Rc<Concurrent<VirtualSystem>>,
    pub v_sys: VirtualSystem,
    pub bridge: Rc<HostBridge>,
}

impl fmt::Debug for ProntoSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProntoSystem").field("pid", &self.v_sys.process_id).finish()
    }
}

/// Runs `task` while pumping `Concurrent<VirtualSystem>` pipe/signal readiness
/// without trapping `HostBridge` async wakeups inside `select()`.
pub async fn run_pronto<F: Future<Output = ()>>(sys: &ProntoSystem, task: F) {
    let mut task = pin!(task);
    let mut sel: Option<Pin<Box<dyn Future<Output = ()> + '_>>> = None;
    std::future::poll_fn(|cx| loop {
        if let Some(mut s) = sel.take() {
            let _ = s.as_mut().poll(cx);
        }
        if task.as_mut().poll(cx).is_ready() {
            return Poll::Ready(());
        }
        if !sys.v_sys.current_process().state().is_alive() {
            return Poll::Ready(());
        }
        let mut s = Box::pin(sys.inner.select());
        if s.as_mut().poll(cx).is_ready() {
            continue;
        }
        sel = Some(s);
        return Poll::Pending;
    })
    .await
}

pub fn normalize_host_rel(virtual_cwd: &str, raw: &str) -> String {
    if raw == "/dev/null" {
        return String::from(raw);
    }
    if raw.starts_with('/') {
        // An absolute path inside the confined guest is rejected by uv.c on the host.
        return String::from(raw);
    }
    let mut stack: Vec<&str> = virtual_cwd
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if stack.pop().is_none() {
                // Traversing above confined root: pass raw path to host so openat2/resolve_mac fails with EACCES.
                return String::from(raw);
            }
        } else {
            stack.push(seg);
        }
    }
    if stack.is_empty() {
        String::from(".")
    } else {
        stack.join("/")
    }
}

pub fn host_parent_dir(path: &str) -> &str {
    let trimmed = if path.len() > 1 { path.trim_end_matches('/') } else { path };
    match trimmed.rfind('/') {
        Some(0) => ".",
        Some(i) => &trimmed[..i],
        None => ".",
    }
}

fn error_to_errno(data: &[u8]) -> Errno {
    let msg = String::from_utf8_lossy(data).to_ascii_lowercase();
    if msg.contains("permission") || msg.contains("denied") || msg.contains("outside") {
        Errno::EACCES
    } else if msg.contains("is a directory") {
        Errno::EISDIR
    } else if msg.contains("not a directory") {
        Errno::ENOTDIR
    } else {
        Errno::ENOENT
    }
}

impl ProntoSystem {
    pub fn new(exec: Executor<'static>, bridge: Rc<HostBridge>) -> Self {
        let v_sys = VirtualSystem::new();
        v_sys.state.borrow_mut().executor = Some(Rc::new(WasmExec(exec)));
        let _ = v_sys.chdir(c"/");
        {
            let proc = v_sys.current_process();
            if let Some(b) = proc.get_fd(Fd::STDIN) {
                bridge.register_ofd(&b.open_file_description, HostOfd::Stdin { buf: Vec::new(), pos: 0, eof: false });
            }
            if let Some(b) = proc.get_fd(Fd::STDOUT) {
                bridge.register_ofd(&b.open_file_description, HostOfd::Stdout);
            }
            if let Some(b) = proc.get_fd(Fd::STDERR) {
                bridge.register_ofd(&b.open_file_description, HostOfd::Stderr);
            }
        }
        Self {
            inner: Rc::new(Concurrent::new(v_sys.clone())),
            v_sys,
            bridge,
        }
    }

    fn from_virtual(v_sys: VirtualSystem, bridge: Rc<HostBridge>) -> Self {
        Self {
            inner: Rc::new(Concurrent::new(v_sys.clone())),
            v_sys,
            bridge,
        }
    }

    pub fn ofd_key(&self, fd: Fd) -> Option<usize> {
        self.v_sys
            .current_process()
            .get_fd(fd)
            .map(|b| Rc::as_ptr(&b.open_file_description) as usize)
    }

    pub fn is_host_fd(&self, fd: Fd) -> bool {
        self.ofd_key(fd)
            .map(|k| self.bridge.host_fds.borrow().contains_key(&k))
            .unwrap_or(false)
    }

    pub fn current_host_path(&self, raw: &str) -> String {
        let cwd = self.current_virtual_cwd();
        normalize_host_rel(&cwd, raw)
    }

    pub fn current_virtual_cwd(&self) -> String {
        let s = self
            .v_sys
            .getcwd()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        if s.is_empty() { String::from("/") } else { s }
    }

    /// Refreshes VirtualSystem's view of the current working directory from host LIST
    /// so POSIX pathname globbing (`*.txt`, `a?`) sees real workspace entries.
    pub async fn sync_cwd_dir(&self) {
        let cwd_str = self.current_virtual_cwd();
        let host_cwd = if cwd_str == "/" { String::from(".") } else { cwd_str.trim_start_matches('/').to_string() };
        let (rop, rdata) = self.bridge.call(LIST, host_cwd.into_bytes()).await;
        if rop != ENTRIES {
            return;
        }
        let entries = proto::entries(&rdata);
        let mut state = self.v_sys.state.borrow_mut();
        let fs = &mut state.file_system;
        if let Ok(dir_inode) = fs.get(&cwd_str) {
            if let FileBody::Directory { ref mut files } = dir_inode.borrow_mut().body {
                files.clear();
            }
        }
        for e in entries {
            let vpath = if cwd_str == "/" {
                concat(&["/", &e.name])
            } else {
                concat(&[&cwd_str, "/", &e.name])
            };
            let mut inode = if e.kind == DIR {
                Inode {
                    body: FileBody::Directory { files: Default::default() },
                    permissions: Mode::from_bits_retain(e.mode),
                }
            } else {
                let mut f = Inode::new([]);
                f.permissions = Mode::from_bits_retain(e.mode);
                f
            };
            let _ = &mut inode;
            let _ = fs.save(&vpath, Rc::new(RefCell::new(inode)));
        }
        let _ = FileSystem::default;
        self.bridge.cwd_dirty.set(false);
    }

    async fn read_once_host(&self, key: usize, buf: &mut [u8]) -> Result<usize> {
        let req = {
            let mut map = self.bridge.host_fds.borrow_mut();
            match map.get_mut(&key).map(|e| &mut e.kind) {
                Some(HostOfd::Stdin { buf: rbuf, pos, .. })
                | Some(HostOfd::HostRead { buf: rbuf, pos, .. })
                    if *pos < rbuf.len() =>
                {
                    let n = buf.len().min(rbuf.len() - *pos);
                    buf[..n].copy_from_slice(&rbuf[*pos..*pos + n]);
                    *pos += n;
                    if *pos == rbuf.len() {
                        rbuf.clear();
                        *pos = 0;
                    }
                    return Ok(n);
                }
                Some(HostOfd::Stdin { eof: true, .. }) | Some(HostOfd::HostRead { eof: true, .. }) => {
                    return Ok(0);
                }
                Some(HostOfd::Stdin { .. }) => Some((READ_STDIN, Vec::new())),
                Some(HostOfd::HostRead { handle, .. }) => Some((READ_FILE, handle.to_le_bytes().to_vec())),
                _ => None,
            }
        };
        let Some((req_op, req_data)) = req else { return Err(Errno::EBADF) };
        let (op, data) = self.bridge.call(req_op, req_data).await;
        if op == ERROR {
            return Err(error_to_errno(&data));
        }
        let _ = (STDIN, DATA);
        let n = buf.len().min(data.len());
        buf[..n].copy_from_slice(&data[..n]);
        let mut map = self.bridge.host_fds.borrow_mut();
        match map.get_mut(&key).map(|e| &mut e.kind) {
            Some(HostOfd::Stdin { buf: rbuf, pos, eof })
            | Some(HostOfd::HostRead { buf: rbuf, pos, eof, .. }) => {
                if data.is_empty() {
                    *eof = true;
                } else if n < data.len() {
                    *rbuf = data[n..].to_vec();
                    *pos = 0;
                }
            }
            _ => {}
        }
        Ok(n)
    }
}

impl Fstat for ProntoSystem {
    type Stat = <VirtualSystem as Fstat>::Stat;
    fn fstat(&self, fd: Fd) -> Result<Self::Stat> { self.inner.fstat(fd) }
    fn fstatat(&self, dir_fd: Fd, path: &CStr, follow_symlinks: bool) -> Result<Self::Stat> {
        self.inner.fstatat(dir_fd, path, follow_symlinks)
    }
    fn is_directory(&self, path: &CStr) -> bool { self.inner.is_directory(path) }
    fn fd_is_pipe(&self, fd: Fd) -> bool { self.inner.fd_is_pipe(fd) }
}
impl IsExecutableFile for ProntoSystem {
    fn is_executable_file(&self, path: &CStr) -> bool { self.inner.is_executable_file(path) }
}
impl Pipe for ProntoSystem {
    fn pipe(&self) -> Result<(Fd, Fd)> { self.inner.pipe() }
}
impl Dup for ProntoSystem {
    fn dup(&self, from: Fd, to_min: Fd, flags: EnumSet<FdFlag>) -> Result<Fd> { self.inner.dup(from, to_min, flags) }
    fn dup2(&self, from: Fd, to: Fd) -> Result<Fd> {
        let r = self.inner.dup2(from, to);
        self.bridge.sweep_closed_fds();
        r
    }
}

impl Open for ProntoSystem {
    fn open(
        &self,
        path: &CStr,
        access: OfdAccess,
        flags: EnumSet<OpenFlag>,
        mode: Mode,
    ) -> impl Future<Output = Result<Fd>> + use<> {
        let raw = path.to_string_lossy().into_owned();
        let this = self.clone();
        async move {
            if raw == "/dev/null" {
                return this.inner.open(&CString::new(raw).unwrap(), access, flags, mode).await;
            }
            let host_path = this.current_host_path(&raw);
            let virt_name = this.bridge.next_virt_name();
            let vcstr = CString::new(virt_name.as_str()).map_err(|_| Errno::EINVAL)?;

            match access {
                OfdAccess::ReadOnly => {
                    let (op, data) = this.bridge.call(OPEN_READ, host_path.into_bytes()).await;
                    if op == ERROR {
                        return Err(error_to_errno(&data));
                    }
                    let handle = handle_from(&data).unwrap_or(0);
                    let _ = this
                        .v_sys
                        .state
                        .borrow_mut()
                        .file_system
                        .save(&virt_name, Rc::new(RefCell::new(Inode::new([]))));
                    let fd = this
                        .inner
                        .open(&vcstr, OfdAccess::ReadOnly, EnumSet::empty(), mode)
                        .await?;
                    if let Some(b) = this.v_sys.current_process().get_fd(fd) {
                        this.bridge.register_ofd(
                            &b.open_file_description,
                            HostOfd::HostRead { handle, buf: Vec::new(), pos: 0, eof: false },
                        );
                    }
                    Ok(fd)
                }
                OfdAccess::WriteOnly | OfdAccess::ReadWrite => {
                    let (sop, sdata) = this.bridge.call(STAT_FOLLOW, host_path.as_bytes().to_vec()).await;
                    if sop == ENTRIES && entries(&sdata).first().map(|e| e.kind == DIR).unwrap_or(false) {
                        return Err(Errno::EISDIR);
                    }
                    let parent = host_parent_dir(&host_path);
                    let mut req = Vec::with_capacity(4 + parent.len());
                    req.extend_from_slice(&0o644u32.to_le_bytes());
                    req.extend_from_slice(parent.as_bytes());
                    let (op, data) = this.bridge.call(TEMP_CREATE, req).await;
                    if op == ERROR {
                        return Err(error_to_errno(&data));
                    }
                    let temp_handle = handle_from(&data).unwrap_or(0);

                    if flags.contains(OpenFlag::Append) && !flags.contains(OpenFlag::Truncate) {
                        let (rop, rdata) = this.bridge.call(OPEN_READ, host_path.as_bytes().to_vec()).await;
                        if rop != ERROR {
                            let rhandle = handle_from(&rdata).unwrap_or(0);
                            loop {
                                let (cop, cdata) = this.bridge.call(READ_FILE, rhandle.to_le_bytes().to_vec()).await;
                                if cop == ERROR || cdata.is_empty() {
                                    break;
                                }
                                let mut wreq = Vec::with_capacity(4 + cdata.len());
                                wreq.extend_from_slice(&temp_handle.to_le_bytes());
                                wreq.extend_from_slice(&cdata);
                                let _ = this.bridge.call(WRITE_FILE, wreq).await;
                            }
                            let _ = this.bridge.call(CLOSE_FILE, rhandle.to_le_bytes().to_vec()).await;
                        }
                    }

                    let _ = this
                        .v_sys
                        .state
                        .borrow_mut()
                        .file_system
                        .save(&virt_name, Rc::new(RefCell::new(Inode::new([]))));
                    let fd = this
                        .inner
                        .open(&vcstr, OfdAccess::WriteOnly, EnumSet::empty(), mode)
                        .await?;
                    if let Some(b) = this.v_sys.current_process().get_fd(fd) {
                        this.bridge.register_ofd(
                            &b.open_file_description,
                            HostOfd::HostWrite { handle: temp_handle, target: host_path },
                        );
                    }
                    Ok(fd)
                }
                _ => Err(Errno::ENOTSUP),
            }
        }
    }

    fn open_tmpfile(&self, parent_dir: &Path) -> Result<Fd> { self.inner.open_tmpfile(parent_dir) }
    fn fdopendir(&self, fd: Fd) -> Result<impl Dir + use<>> { self.inner.fdopendir(fd) }
    fn opendir(&self, path: &CStr) -> Result<impl Dir + use<>> { self.inner.opendir(path) }
}

impl Close for ProntoSystem {
    fn close(&self, fd: Fd) -> Result<()> {
        let r = self.inner.close(fd);
        self.bridge.sweep_closed_fds();
        r
    }
}

impl Read for ProntoSystem {
    fn read<'a>(&self, fd: Fd, buffer: &'a mut [u8]) -> impl Future<Output = Result<usize>> + use<'a> {
        let this = self.clone();
        async move {
            if let Some(key) = this.ofd_key(fd) {
                if this.bridge.host_fds.borrow().contains_key(&key) {
                    return this.read_once_host(key, buffer).await;
                }
            }
            this.inner.read(fd, buffer).await
        }
    }
}

impl ReadAll for ProntoSystem {
    fn read_all_to(&self, fd: Fd, buffer: &mut Vec<u8>) -> impl Future<Output = Result<()>> {
        let this = self.clone();
        async move {
            if this.is_host_fd(fd) {
                let mut tmp = [0u8; 8192];
                loop {
                    let n = this.read(fd, &mut tmp).await?;
                    if n == 0 {
                        return Ok(());
                    }
                    buffer.extend_from_slice(&tmp[..n]);
                }
            }
            this.inner.read_all_to(fd, buffer).await
        }
    }
}

impl Write for ProntoSystem {
    fn write<'a>(&self, fd: Fd, buffer: &'a [u8]) -> impl Future<Output = Result<usize>> + use<'a> {
        let this = self.clone();
        async move {
            enum Target { Std(u8), File(u32), Virt }
            let target = this.ofd_key(fd).and_then(|key| {
                this.bridge.host_fds.borrow().get(&key).map(|e| match e.kind {
                    HostOfd::Stdout => Target::Std(STDOUT),
                    HostOfd::Stderr => Target::Std(STDERR),
                    HostOfd::HostWrite { handle, .. } => Target::File(handle),
                    _ => Target::Virt,
                })
            });
            match target {
                Some(Target::Std(op)) => {
                    this.bridge.push_out(op, buffer);
                    Ok(buffer.len())
                }
                Some(Target::File(handle)) => {
                    let mut req = Vec::with_capacity(4 + buffer.len());
                    req.extend_from_slice(&handle.to_le_bytes());
                    req.extend_from_slice(buffer);
                    let (op, data) = this.bridge.call(WRITE_FILE, req).await;
                    if op == ERROR { Err(error_to_errno(&data)) } else { Ok(buffer.len()) }
                }
                _ => this.inner.write(fd, buffer).await,
            }
        }
    }
}

impl WriteAll for ProntoSystem {
    fn write_all(&self, fd: Fd, data: &[u8]) -> impl Future<Output = Result<()>> {
        let this = self.clone();
        async move {
            if this.is_host_fd(fd) {
                let mut off = 0;
                while off < data.len() {
                    let n = this.write(fd, &data[off..]).await?;
                    off += n;
                }
                return Ok(());
            }
            this.inner.write_all(fd, data).await
        }
    }
}

impl Fork for ProntoSystem {
    fn run_in_child_process<D, F>(&self, shared_data: D, child_task: F) -> (Result<Pid>, D)
    where
        D: Clone + 'static,
        F: AsyncFnOnce(Self, D) + 'static,
    {
        let bridge = Rc::clone(&self.bridge);
        let parent_cwd = self.current_virtual_cwd();
        self.v_sys.run_in_child_process(shared_data, move |child_v_sys, data| async move {
            let child_sys = ProntoSystem::from_virtual(child_v_sys, bridge);
            if let Ok(c_cwd) = CString::new(parent_cwd.as_str()) {
                let _ = child_sys.v_sys.chdir(&c_cwd);
            }
            for sig in [
                ProntoSystem::SIGCHLD,
                ProntoSystem::SIGINT,
                ProntoSystem::SIGTERM,
                ProntoSystem::SIGQUIT,
                ProntoSystem::SIGHUP,
                ProntoSystem::SIGUSR1,
                ProntoSystem::SIGUSR2,
                ProntoSystem::SIGALRM,
                ProntoSystem::SIGPIPE,
            ] {
                if child_sys.inner.get_disposition(sig) == Ok(Disposition::Catch) {
                    let _ = child_sys.inner.set_disposition(sig, Disposition::Catch).await;
                }
            }
            run_pronto(&child_sys, child_task(child_sys.clone(), data)).await;
        })
    }

    fn new_child_process(&self) -> Result<ChildProcessStarter<Self>> {
        unimplemented!("use `run_in_child_process` instead")
    }
}

impl Fcntl for ProntoSystem {
    fn ofd_access(&self, fd: Fd) -> Result<OfdAccess> { self.inner.ofd_access(fd) }
    fn get_and_set_nonblocking(&self, fd: Fd, nonblocking: bool) -> Result<bool> {
        self.inner.get_and_set_nonblocking(fd, nonblocking)
    }
    fn fcntl_getfd(&self, fd: Fd) -> Result<EnumSet<FdFlag>> { self.inner.fcntl_getfd(fd) }
    fn fcntl_setfd(&self, fd: Fd, flags: EnumSet<FdFlag>) -> Result<()> { self.inner.fcntl_setfd(fd, flags) }
}
impl Seek for ProntoSystem {
    fn lseek(&self, fd: Fd, position: SeekFrom) -> Result<u64> { self.inner.lseek(fd, position) }
}
impl Umask for ProntoSystem {
    fn umask(&self, new_mask: Mode) -> Mode { self.inner.umask(new_mask) }
}
impl GetCwd for ProntoSystem {
    fn getcwd(&self) -> Result<PathBuf> { self.inner.getcwd() }
}
impl Chdir for ProntoSystem {
    fn chdir(&self, path: &CStr) -> Result<()> { self.inner.chdir(path) }
}
impl Clock for ProntoSystem {
    fn now(&self) -> Instant { self.inner.now() }
}
impl Times for ProntoSystem {
    fn times(&self) -> Result<CpuTimes> { self.inner.times() }
}
impl Signals for ProntoSystem {
    const SIGABRT: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGABRT;
    const SIGALRM: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGALRM;
    const SIGBUS: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGBUS;
    const SIGCHLD: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGCHLD;
    const SIGCLD: Option<signal::Number> = <Concurrent<VirtualSystem> as Signals>::SIGCLD;
    const SIGCONT: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGCONT;
    const SIGEMT: Option<signal::Number> = <Concurrent<VirtualSystem> as Signals>::SIGEMT;
    const SIGFPE: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGFPE;
    const SIGHUP: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGHUP;
    const SIGILL: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGILL;
    const SIGINFO: Option<signal::Number> = <Concurrent<VirtualSystem> as Signals>::SIGINFO;
    const SIGINT: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGINT;
    const SIGIO: Option<signal::Number> = <Concurrent<VirtualSystem> as Signals>::SIGIO;
    const SIGIOT: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGIOT;
    const SIGKILL: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGKILL;
    const SIGLOST: Option<signal::Number> = <Concurrent<VirtualSystem> as Signals>::SIGLOST;
    const SIGPIPE: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGPIPE;
    const SIGPOLL: Option<signal::Number> = <Concurrent<VirtualSystem> as Signals>::SIGPOLL;
    const SIGPROF: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGPROF;
    const SIGPWR: Option<signal::Number> = <Concurrent<VirtualSystem> as Signals>::SIGPWR;
    const SIGQUIT: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGQUIT;
    const SIGSEGV: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGSEGV;
    const SIGSTKFLT: Option<signal::Number> = <Concurrent<VirtualSystem> as Signals>::SIGSTKFLT;
    const SIGSTOP: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGSTOP;
    const SIGSYS: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGSYS;
    const SIGTERM: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGTERM;
    const SIGTHR: Option<signal::Number> = <Concurrent<VirtualSystem> as Signals>::SIGTHR;
    const SIGTRAP: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGTRAP;
    const SIGTSTP: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGTSTP;
    const SIGTTIN: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGTTIN;
    const SIGTTOU: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGTTOU;
    const SIGURG: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGURG;
    const SIGUSR1: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGUSR1;
    const SIGUSR2: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGUSR2;
    const SIGVTALRM: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGVTALRM;
    const SIGWINCH: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGWINCH;
    const SIGXCPU: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGXCPU;
    const SIGXFSZ: signal::Number = <Concurrent<VirtualSystem> as Signals>::SIGXFSZ;
    fn sigrt_range(&self) -> Option<RangeInclusive<signal::Number>> { self.inner.sigrt_range() }
    fn iter_sigrt(&self) -> impl DoubleEndedIterator<Item = signal::Number> + use<> { self.inner.iter_sigrt() }
}
impl GetPid for ProntoSystem {
    fn getsid(&self, pid: Pid) -> Result<Pid> { self.inner.getsid(pid) }
    fn getpid(&self) -> Pid { self.inner.getpid() }
    fn getppid(&self) -> Pid { self.inner.getppid() }
    fn getpgrp(&self) -> Pid { self.inner.getpgrp() }
}
impl SetPgid for ProntoSystem {
    fn setpgid(&self, pid: Pid, pgid: Pid) -> Result<()> { self.inner.setpgid(pid, pgid) }
}
impl Sigmask for ProntoSystem {
    type Sigset = <Concurrent<VirtualSystem> as Sigmask>::Sigset;
    fn sigmask(
        &self,
        op: Option<(SigmaskOp, &Self::Sigset)>,
        old_mask: Option<&mut Self::Sigset>,
    ) -> impl Future<Output = Result<()>> + use<> {
        self.inner.sigmask(op, old_mask)
    }
}
impl SignalSystem for ProntoSystem {
    fn get_disposition(&self, signal: signal::Number) -> Result<Disposition> {
        self.inner.get_disposition(signal)
    }
    fn set_disposition(
        &self,
        signal: signal::Number,
        disposition: Disposition,
    ) -> impl Future<Output = Result<Disposition>> + use<> {
        self.inner.set_disposition(signal, disposition)
    }
}
impl GetSigaction for ProntoSystem {
    fn get_sigaction(&self, signal: signal::Number) -> Result<Disposition> { self.inner.get_sigaction(signal) }
}
impl Sigaction for ProntoSystem {
    fn sigaction(&self, signal: signal::Number, action: Disposition) -> Result<Disposition> {
        self.inner.sigaction(signal, action)
    }
}
impl CaughtSignals for ProntoSystem {
    fn caught_signals(&self) -> Vec<signal::Number> { self.v_sys.caught_signals() }
}
impl SendSignal for ProntoSystem {
    fn kill(&self, target: Pid, signal: Option<signal::Number>) -> impl Future<Output = Result<()>> + use<> {
        self.inner.kill(target, signal)
    }
    fn raise(&self, signal: signal::Number) -> impl Future<Output = Result<()>> + use<> {
        self.inner.raise(signal)
    }
}
impl Isatty for ProntoSystem {
    fn isatty(&self, fd: Fd) -> bool { self.inner.isatty(fd) }
}
impl TcGetPgrp for ProntoSystem {
    fn tcgetpgrp(&self, fd: Fd) -> Result<Pid> { self.inner.tcgetpgrp(fd) }
}
impl TcSetPgrp for ProntoSystem {
    fn tcsetpgrp(&self, fd: Fd, pgid: Pid) -> impl Future<Output = Result<()>> + use<> {
        self.inner.tcsetpgrp(fd, pgid)
    }
}
impl Wait for ProntoSystem {
    fn wait(&self, target: Pid) -> Result<Option<(Pid, ProcessState)>> { self.inner.wait(target) }
}
impl Exec for ProntoSystem {
    fn execve(&self, path: &CStr, args: &[CString], envs: &[CString]) -> impl Future<Output = Result<Infallible>> + use<> {
        self.inner.execve(path, args, envs)
    }
}
impl Exit for ProntoSystem {
    fn exit(&self, exit_status: ExitStatus) -> impl Future<Output = Infallible> + use<> {
        self.inner.exit(exit_status)
    }
}
impl GetUid for ProntoSystem {
    fn getuid(&self) -> Uid { self.inner.getuid() }
    fn geteuid(&self) -> Uid { self.inner.geteuid() }
    fn getgid(&self) -> Gid { self.inner.getgid() }
    fn getegid(&self) -> Gid { self.inner.getegid() }
}
impl GetPw for ProntoSystem {
    fn getpwnam_dir(&self, name: &CStr) -> Result<Option<PathBuf>> { self.inner.getpwnam_dir(name) }
}
impl Sysconf for ProntoSystem {
    fn confstr_path(&self) -> Result<UnixString> { self.inner.confstr_path() }
}
impl ShellPath for ProntoSystem {
    fn shell_path(&self) -> CString { self.inner.shell_path() }
}
impl GetRlimit for ProntoSystem {
    fn getrlimit(&self, resource: Resource) -> Result<LimitPair> { self.inner.getrlimit(resource) }
}
impl SetRlimit for ProntoSystem {
    fn setrlimit(&self, resource: Resource, limits: LimitPair) -> Result<()> { self.inner.setrlimit(resource, limits) }
}
impl Sleep for ProntoSystem {
    fn sleep_until(&self, deadline: Instant) -> impl Future<Output = ()> {
        let dur = deadline.saturating_duration_since(self.now());
        self.sleep(dur)
    }
    fn sleep(&self, duration: Duration) -> impl Future<Output = ()> {
        let this = self.clone();
        async move {
            let ms = ((duration.as_nanos() + 999_999) / 1_000_000) as u64;
            let name = b"child:sh_sleep";
            let mut req = Vec::with_capacity(9 + name.len());
            req.push(1);
            req.extend_from_slice(&ms.to_le_bytes());
            req.extend_from_slice(name);
            this.bridge.push_out(ARM_TIMER, &req);
            let _ = this.bridge.call(AWAIT_TICK, Vec::new()).await;
            if let Some(ref mut now) = this.v_sys.state.borrow_mut().now {
                *now += duration;
            }
        }
    }
}
impl WaitForSignals for ProntoSystem {
    fn wait_for_signals(&self) -> impl Future<Output = Rc<yash_env::system::concurrency::SignalList>> {
        self.inner.wait_for_signals()
    }
}
impl Select for ProntoSystem {
    fn peek(&self) { self.inner.peek() }
    fn select(&self) -> impl Future<Output = ()> { self.inner.select() }
}
