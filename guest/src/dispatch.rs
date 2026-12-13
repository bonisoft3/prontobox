use crate::archives::{run_cpio, run_tar, run_unzip};
use crate::awk::run_awk;
use crate::bc_dc::{run_bc, run_dc};
use crate::bridge::HostBridge;
use crate::compress::{run_compress_cmd, Codec};
use crate::diff::run_diff;
use crate::fs_extra::{run_dd, run_env, run_install};
use crate::grep::run_grep;
use crate::guest_io::{bridge_list, bridge_read_file, bridge_stat, BridgeIo, GuestIo, ShellIo};
use crate::patch::run_patch;
use crate::sed::run_sed;
use crate::sh::run_sh_with_ctx;
use crate::split_dos::{run_dos2unix, run_split};
use crate::system::{normalize_host_rel, ProntoSystem};
use crate::time_cmds::{run_time, run_timeout, run_watch};
use crate::xargs::run_xargs;
use pronto_cli::machine::Utility;
use pronto_cli::proto::{
    self, Out, ARM_TIMER, AWAIT_TICK, CANCEL_TIMERS, CHOWN, COMMIT_TEMP, DONE, ERROR, GET_ENV,
    LINK, LIST, MKDIR, MKFIFO, OPEN_READ, READLINK, READ_STDIN, REALPATH, RENAME, SET_META, START,
    STAT, STATFS, STAT_FOLLOW, STDERR, STDIN, STDOUT, SYMLINK, SYNC, TEMP_CREATE, TICK, TRUNCATE,
    UNLINK,
};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use yash_env::io::Fd;
use yash_env::system::concurrency::{ReadAll, WriteAll};
use yash_env::system::Read;
use yash_env::Env;
use yash_executor::Executor;

pub trait ExecIo {
    fn cwd(&self) -> String;
    fn env_overrides(&self) -> Option<&[(String, String)]>;
    fn bridge(&self) -> &Rc<HostBridge>;
    fn executor(&self) -> Executor<'static>;
    fn read_stdin_chunk(&self, max: usize) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + '_>>;
    fn read_stdin_all(&self) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + '_>>;
    fn read_file<'a>(&'a self, path: &'a str) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + 'a>>;
    fn write_stdout<'a>(&'a self, data: &'a [u8]) -> Pin<Box<dyn Future<Output = Result<(), String>> + 'a>>;
    fn write_stderr<'a>(&'a self, data: &'a [u8]) -> Pin<Box<dyn Future<Output = Result<(), String>> + 'a>>;
    fn on_mutated(&self) -> Pin<Box<dyn Future<Output = ()> + '_>>;
}

pub struct StandaloneCtx<'a> {
    pub bridge: &'a Rc<HostBridge>,
    pub exec: Executor<'static>,
    pub env_overrides: Option<Vec<(String, String)>>,
}

impl ExecIo for StandaloneCtx<'_> {
    fn cwd(&self) -> String { String::from("/") }
    fn env_overrides(&self) -> Option<&[(String, String)]> { self.env_overrides.as_deref() }
    fn bridge(&self) -> &Rc<HostBridge> { self.bridge }
    fn executor(&self) -> Executor<'static> { self.exec.clone() }
    fn read_stdin_chunk(&self, _max: usize) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + '_>> {
        Box::pin(async move {
            let (op, data) = self.bridge.call(READ_STDIN, Vec::new()).await;
            if op == ERROR {
                return Err(String::from_utf8_lossy(&data).into_owned());
            }
            Ok(data)
        })
    }
    fn read_stdin_all(&self) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + '_>> {
        Box::pin(async move { BridgeIo(self.bridge).read_stdin().await })
    }
    fn read_file<'a>(&'a self, path: &'a str) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + 'a>> {
        Box::pin(async move {
            let host_path = normalize_host_rel("/", path);
            bridge_read_file(self.bridge, &host_path).await
        })
    }
    fn write_stdout<'a>(&'a self, data: &'a [u8]) -> Pin<Box<dyn Future<Output = Result<(), String>> + 'a>> {
        Box::pin(async move {
            self.bridge.push_out(STDOUT, data);
            Ok(())
        })
    }
    fn write_stderr<'a>(&'a self, data: &'a [u8]) -> Pin<Box<dyn Future<Output = Result<(), String>> + 'a>> {
        Box::pin(async move {
            self.bridge.push_out(STDERR, data);
            Ok(())
        })
    }
    fn on_mutated(&self) -> Pin<Box<dyn Future<Output = ()> + '_>> {
        Box::pin(async {})
    }
}

pub struct ShellCtx<'a> {
    pub sys: &'a ProntoSystem,
    pub exec: Executor<'static>,
    pub env_overrides: Option<Vec<(String, String)>>,
}

impl ExecIo for ShellCtx<'_> {
    fn cwd(&self) -> String { self.sys.current_virtual_cwd() }
    fn env_overrides(&self) -> Option<&[(String, String)]> { self.env_overrides.as_deref() }
    fn bridge(&self) -> &Rc<HostBridge> { &self.sys.bridge }
    fn executor(&self) -> Executor<'static> { self.exec.clone() }
    fn read_stdin_chunk(&self, max: usize) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + '_>> {
        Box::pin(async move {
            let mut buf = vec![0u8; max];
            match self.sys.read(Fd::STDIN, &mut buf).await {
                Ok(n) => {
                    buf.truncate(n);
                    Ok(buf)
                }
                Err(e) => Err(format!("{e}")),
            }
        })
    }
    fn read_stdin_all(&self) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + '_>> {
        Box::pin(async move { self.sys.read_all(Fd::STDIN).await.map_err(|e| format!("stdin: {e}")) })
    }
    fn read_file<'a>(&'a self, path: &'a str) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + 'a>> {
        Box::pin(async move { ShellIo(self.sys).read_file(path).await })
    }
    fn write_stdout<'a>(&'a self, data: &'a [u8]) -> Pin<Box<dyn Future<Output = Result<(), String>> + 'a>> {
        Box::pin(async move { self.sys.write_all(Fd::STDOUT, data).await.map_err(|e| format!("{e}")) })
    }
    fn write_stderr<'a>(&'a self, data: &'a [u8]) -> Pin<Box<dyn Future<Output = Result<(), String>> + 'a>> {
        Box::pin(async move { self.sys.write_all(Fd::STDERR, data).await.map_err(|e| format!("{e}")) })
    }
    fn on_mutated(&self) -> Pin<Box<dyn Future<Output = ()> + '_>> {
        Box::pin(async move { self.sys.sync_cwd_dir().await; })
    }
}

pub struct CtxGuestIo<'a>(pub &'a dyn ExecIo);

impl GuestIo for CtxGuestIo<'_> {
    async fn read_stdin(&self) -> Result<Vec<u8>, String> { self.0.read_stdin_all().await }
    async fn read_file(&self, path: &str) -> Result<Vec<u8>, String> { self.0.read_file(path).await }
    async fn stat_entry(&self, path: &str, follow: bool) -> Result<pronto_cli::proto::Entry, String> {
        let host_path = normalize_host_rel(&self.0.cwd(), path);
        bridge_stat(self.0.bridge(), &host_path, follow).await
    }
    async fn list_dir(&self, path: &str) -> Result<Vec<pronto_cli::proto::Entry>, String> {
        let host_path = normalize_host_rel(&self.0.cwd(), path);
        bridge_list(self.0.bridge(), &host_path).await
    }
    async fn write_stdout(&self, data: &[u8]) { let _ = self.0.write_stdout(data).await; }
    async fn write_stderr(&self, data: &[u8]) { let _ = self.0.write_stderr(data).await; }
}

pub fn rewrite_host_request(cwd: &str, op: u8, payload: &[u8]) -> (u8, Vec<u8>, bool) {
    let map = |raw: &[u8]| normalize_host_rel(cwd, &String::from_utf8_lossy(raw)).into_bytes();
    let split_two = |start: usize| -> Option<(&[u8], &[u8])> {
        if payload.len() < start + 2 {
            return None;
        }
        let a_len = u16::from_le_bytes([payload[start], payload[start + 1]]) as usize;
        if start + 2 + a_len > payload.len() {
            return None;
        }
        Some((&payload[start + 2..start + 2 + a_len], &payload[start + 2 + a_len..]))
    };

    match op {
        OPEN_READ | STAT | STAT_FOLLOW | LIST | READLINK | REALPATH | STATFS => {
            (op, map(if op == STATFS && payload.is_empty() { b"." } else { payload }), false)
        }
        SYNC => {
            if payload.is_empty() {
                (op, Vec::new(), true)
            } else {
                (op, map(payload), true)
            }
        }
        TEMP_CREATE | MKDIR | MKFIFO if payload.len() >= 4 => {
            let mut out = payload[..4].to_vec();
            out.extend_from_slice(&map(&payload[4..]));
            (op, out, op == MKDIR || op == MKFIFO)
        }
        CHOWN | TRUNCATE if payload.len() >= 9 => {
            let mut out = payload[..9].to_vec();
            out.extend_from_slice(&map(&payload[9..]));
            (op, out, true)
        }
        UNLINK if payload.len() >= 17 => {
            let mut out = payload[..17].to_vec();
            out.extend_from_slice(&map(&payload[17..]));
            (op, out, true)
        }
        SET_META if payload.len() >= 21 => {
            let mut out = payload[..21].to_vec();
            out.extend_from_slice(&map(&payload[21..]));
            (op, out, true)
        }
        LINK => {
            if let Some((src, dst)) = split_two(0) {
                let s = map(src);
                let d = map(dst);
                let mut out = Vec::with_capacity(2 + s.len() + d.len());
                out.extend_from_slice(&(s.len() as u16).to_le_bytes());
                out.extend_from_slice(&s);
                out.extend_from_slice(&d);
                return (op, out, true);
            }
            (op, payload.to_vec(), true)
        }
        SYMLINK => {
            if let Some((target, link_path)) = split_two(0) {
                let lp = map(link_path);
                let mut out = Vec::with_capacity(2 + target.len() + lp.len());
                out.extend_from_slice(&(target.len() as u16).to_le_bytes());
                out.extend_from_slice(target);
                out.extend_from_slice(&lp);
                return (op, out, true);
            }
            (op, payload.to_vec(), true)
        }
        RENAME => {
            if let Some((src, dst)) = split_two(18) {
                let s = map(src);
                let d = map(dst);
                let mut out = Vec::with_capacity(20 + s.len() + d.len());
                out.extend_from_slice(&payload[..18]);
                out.extend_from_slice(&(s.len() as u16).to_le_bytes());
                out.extend_from_slice(&s);
                out.extend_from_slice(&d);
                return (op, out, true);
            }
            (op, payload.to_vec(), true)
        }
        COMMIT_TEMP => {
            if let Some((dst, src)) = split_two(22) {
                let d = map(dst);
                let s = if src.is_empty() { Vec::new() } else { map(src) };
                let mut out = Vec::with_capacity(24 + d.len() + s.len());
                out.extend_from_slice(&payload[..22]);
                out.extend_from_slice(&(d.len() as u16).to_le_bytes());
                out.extend_from_slice(&d);
                out.extend_from_slice(&s);
                return (op, out, true);
            }
            (op, payload.to_vec(), true)
        }
        _ => (op, payload.to_vec(), false),
    }
}

pub async fn drive_utility(
    ctx: &dyn ExecIo,
    mut utility: Box<dyn Utility>,
    args: &[String],
) -> u8 {
    let mut start_data = Vec::new();
    for (idx, a) in args.iter().enumerate() {
        if idx > 0 {
            start_data.push(0);
        }
        start_data.extend_from_slice(a.as_bytes());
    }

    let mut op = START;
    let mut data = start_data;
    let mut dirty = false;

    loop {
        let mut rows = Vec::new();
        utility.step(op, &data, &mut Out(&mut rows));

        let mut p = 0;
        let mut next_req: Option<(u8, Vec<u8>)> = None;
        let mut exit_code: Option<u8> = None;
        let mut broken_pipe = false;

        while p + 5 <= rows.len() {
            let r_op = rows[p];
            let r_len = u32::from_le_bytes([rows[p + 1], rows[p + 2], rows[p + 3], rows[p + 4]]) as usize;
            if p + 5 + r_len > rows.len() {
                break;
            }
            let payload = &rows[p + 5..p + 5 + r_len];
            match r_op {
                STDOUT => {
                    if ctx.write_stdout(payload).await.is_err() {
                        broken_pipe = true;
                        break;
                    }
                }
                STDERR => {
                    let _ = ctx.write_stderr(payload).await;
                }
                ARM_TIMER if payload.len() >= 9 => {
                    let mut mapped = Vec::with_capacity(payload.len() + 6);
                    mapped.push(1); // child owner
                    mapped.extend_from_slice(&payload[1..9]);
                    mapped.extend_from_slice(b"child:");
                    mapped.extend_from_slice(&payload[9..]);
                    ctx.bridge().push_out(ARM_TIMER, &mapped);
                }
                CANCEL_TIMERS => {
                    ctx.bridge().push_out(CANCEL_TIMERS, &[1]);
                }
                // The utility's state rows answer nothing: the host takes them
                // in order, before the request its step ends on.
                proto::CONTEXT | proto::EFFECT => {
                    ctx.bridge().push_out(r_op, payload);
                }
                proto::EXIT => {
                    exit_code = Some(*payload.first().unwrap_or(&0));
                }
                proto::TRACE => {}
                req => {
                    next_req = Some((req, payload.to_vec()));
                }
            }
            p += 5 + r_len;
        }

        if broken_pipe {
            ctx.bridge().push_out(CANCEL_TIMERS, &[1]);
            return 0;
        }

        if let Some(code) = exit_code {
            if dirty {
                ctx.on_mutated().await;
            }
            return code;
        }

        let Some((req_op, req_payload)) = next_req else {
            return 125;
        };

        if req_op == READ_STDIN {
            match ctx.read_stdin_chunk(8192).await {
                Ok(buf) => {
                    op = STDIN;
                    data = buf;
                }
                Err(e) => {
                    op = ERROR;
                    data = e.into_bytes();
                }
            }
        } else if req_op == AWAIT_TICK {
            let (resp_op, resp_data) = ctx.bridge().call(AWAIT_TICK, Vec::new()).await;
            if resp_op == TICK && resp_data.len() >= 16 {
                if let Some(stripped) = resp_data[16..].strip_prefix(b"child:") {
                    let mut mapped = Vec::with_capacity(16 + stripped.len());
                    mapped.extend_from_slice(&resp_data[..16]);
                    mapped.extend_from_slice(stripped);
                    op = TICK;
                    data = mapped;
                } else {
                    op = resp_op;
                    data = resp_data;
                }
            } else {
                op = resp_op;
                data = resp_data;
            }
        } else if req_op == GET_ENV {
            if let Some(vars) = ctx.env_overrides() {
                let mut buf = vec![0u8];
                for (idx, (k, v)) in vars.iter().enumerate() {
                    if idx > 0 {
                        buf.push(0);
                    }
                    buf.extend_from_slice(k.as_bytes());
                    buf.push(b'=');
                    buf.extend_from_slice(v.as_bytes());
                }
                op = DONE;
                data = buf;
            } else {
                let (resp_op, resp_data) = ctx.bridge().call(req_op, Vec::new()).await;
                op = resp_op;
                data = resp_data;
            }
        } else {
            let cwd = ctx.cwd();
            let (mapped_op, mapped_payload, mutated) = rewrite_host_request(&cwd, req_op, &req_payload);
            if mutated {
                dirty = true;
            }
            let (resp_op, resp_data) = ctx.bridge().call(mapped_op, mapped_payload).await;
            op = resp_op;
            data = resp_data;
        }
    }
}

pub fn run_command<'a>(
    ctx: &'a dyn ExecIo,
    cmd: &'a str,
    args: Vec<String>,
) -> Pin<Box<dyn Future<Output = u8> + 'a>> {
    Box::pin(async move {
        if let Some(native) = prontobox::native_applet(cmd) {
            return drive_utility(ctx, native, &args).await;
        }
        let io = CtxGuestIo(ctx);
        match cmd {
            "grep" => run_grep(&io, &args).await,
            "diff" => run_diff(&io, &args).await,
            "sh" => run_sh_with_ctx(ctx, &args).await,
            "time" => run_time(ctx, &args).await,
            "timeout" => run_timeout(ctx, &args, true).await,
            "watch" => run_watch(ctx, &args, true).await,
            "install" => run_install(ctx, &args).await,
            "dd" => run_dd(ctx, &args).await,
            "env" => run_env(ctx, &args).await,
            "sed" => run_sed(ctx, &args).await,
            "awk" => run_awk(ctx, &args).await,
            "xargs" => run_xargs(ctx, &args).await,
            "patch" => run_patch(ctx, &args).await,
            "bc" => run_bc(ctx, &args).await,
            "dc" => run_dc(ctx, &args).await,
            "split" => run_split(ctx, &args).await,
            "dos2unix" => run_dos2unix(ctx, &args, false).await,
            "unix2dos" => run_dos2unix(ctx, &args, true).await,
            "gzip" => run_compress_cmd(ctx, &args, Codec::Gzip, false, false).await,
            "gunzip" => run_compress_cmd(ctx, &args, Codec::Gzip, true, false).await,
            "zcat" => run_compress_cmd(ctx, &args, Codec::Gzip, true, true).await,
            "bzip2" => run_compress_cmd(ctx, &args, Codec::Bzip2, false, false).await,
            "bunzip2" => run_compress_cmd(ctx, &args, Codec::Bzip2, true, false).await,
            "xz" => run_compress_cmd(ctx, &args, Codec::Xz, false, false).await,
            "unxz" => run_compress_cmd(ctx, &args, Codec::Xz, true, false).await,
            "tar" => run_tar(ctx, &args).await,
            "unzip" => run_unzip(ctx, &args).await,
            "cpio" => run_cpio(ctx, &args).await,
            _ => {
                let _ = ctx.write_stderr(format!("{cmd}: not found\n").as_bytes()).await;
                127
            }
        }
    })
}

pub async fn run_in_shell(
    env: &mut Env<ProntoSystem>,
    cmd: &str,
    args: Vec<String>,
) -> u8 {
    let mut exported = Vec::new();
    for cstr in env.variables.env_c_strings() {
        if let Ok(s) = cstr.to_str() {
            if let Some((k, v)) = s.split_once('=') {
                exported.push((String::from(k), String::from(v)));
            }
        }
    }
    let ctx = ShellCtx {
        sys: &env.system,
        exec: Executor::new(),
        env_overrides: Some(exported),
    };
    run_command(&ctx, cmd, args).await
}
