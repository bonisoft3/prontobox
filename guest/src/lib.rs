mod archives;
mod awk;
mod bc_dc;
mod bridge;
mod compress;
mod diff;
mod dispatch;
mod fs_extra;
mod grep;
mod guest_io;
mod patch;
mod sed;
mod sh;
mod split_dos;
mod system;
mod time_cmds;
mod xargs;

use archives::{run_cpio, run_tar, run_unzip};
use awk::run_awk;
use bc_dc::{run_bc, run_dc};
use bridge::HostBridge;
use compress::{run_compress_cmd, Codec};
use diff::run_diff;
use dispatch::StandaloneCtx;
use fs_extra::{run_dd, run_env, run_install};
use grep::run_grep;
use guest_io::BridgeIo;
use patch::run_patch;
use pronto_cli::proto::{self, START};
use sed::run_sed;
use sh::run_sh_standalone;
use split_dos::{run_dos2unix, run_split};
use std::cell::RefCell;
use std::rc::Rc;
use time_cmds::{run_time, run_timeout, run_watch};
use xargs::run_xargs;
use yash_executor::{forwarder::Receiver, Executor};

enum UtilityKind {
    Sh,
    Grep,
    Diff,
    Time,
    Timeout,
    Watch,
    Install,
    Dd,
    Env,
    Sed,
    Awk,
    Xargs,
    Patch,
    Bc,
    Dc,
    Split,
    Dos2unix,
    Unix2dos,
    Gzip,
    Gunzip,
    Zcat,
    Bzip2,
    Bunzip2,
    Xz,
    Unxz,
    Tar,
    Unzip,
    Cpio,
}

struct Session {
    kind: UtilityKind,
    exec: Executor<'static>,
    bridge: Rc<HostBridge>,
    done: Option<Receiver<u8>>,
    in_buf: Vec<u8>,
    out_buf: Vec<u8>,
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

#[no_mangle]
pub extern "C" fn guest_in_buf(len: u32) -> u32 {
    SESSION.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let sess = borrow.get_or_insert_with(|| Session {
            kind: UtilityKind::Sh,
            exec: Executor::new(),
            bridge: HostBridge::new(),
            done: None,
            in_buf: Vec::new(),
            out_buf: Vec::new(),
        });
        let need = len as usize;
        if sess.in_buf.len() < need {
            sess.in_buf.resize(need, 0);
        }
        sess.in_buf.as_mut_ptr() as usize as u32
    })
}

#[no_mangle]
pub extern "C" fn guest_init(name_len: u32) -> u32 {
    SESSION.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(sess) = borrow.as_mut() else { return 0 };
        let name = String::from_utf8_lossy(&sess.in_buf[..name_len as usize]).into_owned();
        sess.kind = match name.as_str() {
            "sh" => UtilityKind::Sh,
            "grep" => UtilityKind::Grep,
            "diff" => UtilityKind::Diff,
            "time" => UtilityKind::Time,
            "timeout" => UtilityKind::Timeout,
            "watch" => UtilityKind::Watch,
            "install" => UtilityKind::Install,
            "dd" => UtilityKind::Dd,
            "env" => UtilityKind::Env,
            "sed" => UtilityKind::Sed,
            "awk" => UtilityKind::Awk,
            "xargs" => UtilityKind::Xargs,
            "patch" => UtilityKind::Patch,
            "bc" => UtilityKind::Bc,
            "dc" => UtilityKind::Dc,
            "split" => UtilityKind::Split,
            "dos2unix" => UtilityKind::Dos2unix,
            "unix2dos" => UtilityKind::Unix2dos,
            "gzip" => UtilityKind::Gzip,
            "gunzip" => UtilityKind::Gunzip,
            "zcat" => UtilityKind::Zcat,
            "bzip2" => UtilityKind::Bzip2,
            "bunzip2" => UtilityKind::Bunzip2,
            "xz" => UtilityKind::Xz,
            "unxz" => UtilityKind::Unxz,
            "tar" => UtilityKind::Tar,
            "unzip" => UtilityKind::Unzip,
            "cpio" => UtilityKind::Cpio,
            _ => {
                *borrow = None;
                return 0;
            }
        };
        sess.exec = Executor::new();
        sess.bridge = HostBridge::new();
        sess.done = None;
        sess.out_buf.clear();
        1
    })
}

#[no_mangle]
pub extern "C" fn guest_step(op: u32, data_len: u32) -> u32 {
    SESSION.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(sess) = borrow.as_mut() else { return 0 };
        let op_u8 = op as u8;
        let data = sess.in_buf[..data_len as usize].to_vec();

        if op_u8 == START && sess.done.is_none() {
            let args = proto::args(&data);
            let bridge = Rc::clone(&sess.bridge);
            let exec_for_sh = sess.exec.clone();
            let recv = match sess.kind {
                UtilityKind::Sh => unsafe {
                    sess.exec.spawn(async move { run_sh_standalone(&bridge, exec_for_sh, &args).await })
                },
                UtilityKind::Grep => unsafe {
                    sess.exec.spawn(async move { run_grep(&BridgeIo(&bridge), &args).await })
                },
                UtilityKind::Diff => unsafe {
                    sess.exec.spawn(async move { run_diff(&BridgeIo(&bridge), &args).await })
                },
                UtilityKind::Time => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_time(&ctx, &args).await
                    })
                },
                UtilityKind::Timeout => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_timeout(&ctx, &args, false).await
                    })
                },
                UtilityKind::Watch => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_watch(&ctx, &args, false).await
                    })
                },
                UtilityKind::Install => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_install(&ctx, &args).await
                    })
                },
                UtilityKind::Dd => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_dd(&ctx, &args).await
                    })
                },
                UtilityKind::Env => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_env(&ctx, &args).await
                    })
                },
                UtilityKind::Sed => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_sed(&ctx, &args).await
                    })
                },
                UtilityKind::Awk => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_awk(&ctx, &args).await
                    })
                },
                UtilityKind::Xargs => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_xargs(&ctx, &args).await
                    })
                },
                UtilityKind::Patch => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_patch(&ctx, &args).await
                    })
                },
                UtilityKind::Bc => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_bc(&ctx, &args).await
                    })
                },
                UtilityKind::Dc => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_dc(&ctx, &args).await
                    })
                },
                UtilityKind::Split => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_split(&ctx, &args).await
                    })
                },
                UtilityKind::Dos2unix => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_dos2unix(&ctx, &args, false).await
                    })
                },
                UtilityKind::Unix2dos => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_dos2unix(&ctx, &args, true).await
                    })
                },
                UtilityKind::Gzip => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_compress_cmd(&ctx, &args, Codec::Gzip, false, false).await
                    })
                },
                UtilityKind::Gunzip => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_compress_cmd(&ctx, &args, Codec::Gzip, true, false).await
                    })
                },
                UtilityKind::Zcat => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_compress_cmd(&ctx, &args, Codec::Gzip, true, true).await
                    })
                },
                UtilityKind::Bzip2 => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_compress_cmd(&ctx, &args, Codec::Bzip2, false, false).await
                    })
                },
                UtilityKind::Bunzip2 => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_compress_cmd(&ctx, &args, Codec::Bzip2, true, false).await
                    })
                },
                UtilityKind::Xz => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_compress_cmd(&ctx, &args, Codec::Xz, false, false).await
                    })
                },
                UtilityKind::Unxz => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_compress_cmd(&ctx, &args, Codec::Xz, true, false).await
                    })
                },
                UtilityKind::Tar => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_tar(&ctx, &args).await
                    })
                },
                UtilityKind::Unzip => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_unzip(&ctx, &args).await
                    })
                },
                UtilityKind::Cpio => unsafe {
                    sess.exec.spawn(async move {
                        let ctx = StandaloneCtx { bridge: &bridge, exec: exec_for_sh, env_overrides: None };
                        run_cpio(&ctx, &args).await
                    })
                },
            };
            sess.done = Some(recv);
        } else {
            sess.bridge.deliver(op_u8, &data);
        }

        sess.exec.run_until_stalled();
        let exit_code = sess.done.as_mut().and_then(|r| r.try_receive().ok());
        sess.out_buf = sess.bridge.take_step_output(exit_code);
        sess.out_buf.len() as u32
    })
}

#[no_mangle]
pub extern "C" fn guest_out_ptr() -> u32 {
    SESSION.with(|cell| {
        let borrow = cell.borrow();
        borrow.as_ref().map(|s| s.out_buf.as_ptr() as usize as u32).unwrap_or(0)
    })
}
