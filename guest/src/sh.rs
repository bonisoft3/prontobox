use crate::bridge::HostBridge;
use crate::dispatch::{run_command, run_in_shell, ExecIo, StandaloneCtx};
use crate::guest_io::{BridgeIo, GuestIo, ShellIo};
use crate::system::{normalize_host_rel, run_pronto, ProntoSystem};
use pronto_cli::proto::{ENTRIES, GET_ENV, STAT_FOLLOW};
use std::cell::RefCell;
use std::ffi::CString;
use std::future::Future;
use std::ops::ControlFlow;
use std::pin::Pin;
use std::rc::Rc;
use yash_env::builtin::Type::Elective;
use yash_env::builtin::{self, Builtin};
use yash_env::io::Fd;
use yash_env::option::{Option as ShellOpt, State};
use yash_env::parser::IsKeyword;
use yash_env::prompt::GetPrompt;
use yash_env::semantics::command::RunFunction;
use yash_env::semantics::{Divert, ExitStatus, Field, RunReadEvalLoop};
use yash_env::system::concurrency::WriteAll;
use yash_env::system::Chdir;
use yash_env::trap::RunSignalTrapIfCaught;
use yash_env::variable::Scope;
use yash_env::Env;
use yash_executor::Executor;
use yash_semantics::command::simple_command::execute_function_body;
use yash_semantics::read_eval_loop;
use yash_syntax::parser::lex::Lexer;

fn normalize_virtual(cwd: &str, raw: &str) -> Option<String> {
    let mut stack: Vec<&str> = if raw.starts_with('/') {
        Vec::new()
    } else {
        cwd.split('/').filter(|s| !s.is_empty() && *s != ".").collect()
    };
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            stack.pop()?;
        } else {
            stack.push(seg);
        }
    }
    if stack.is_empty() {
        Some(String::from("/"))
    } else {
        Some(format!("/{}", stack.join("/")))
    }
}

macro_rules! insert_dispatch_builtins {
    ($builtins:expr, $( ($cmd:expr, $fn_name:ident) ),* $(,)?) => {
        $(
            fn $fn_name(
                env: &mut Env<ProntoSystem>,
                fields: Vec<Field>,
            ) -> Pin<Box<dyn Future<Output = builtin::Result> + '_>> {
                Box::pin(async move {
                    let args: Vec<String> = fields.into_iter().map(|f| f.value).collect();
                    let code = run_in_shell(env, $cmd, args).await;
                    builtin::Result::new(ExitStatus(code as i32))
                })
            }
            $builtins.insert($cmd, Builtin::new(Elective, $fn_name));
        )*
    };
}

fn cd_builtin(
    env: &mut Env<ProntoSystem>,
    fields: Vec<Field>,
) -> Pin<Box<dyn Future<Output = builtin::Result> + '_>> {
    Box::pin(async move {
        let mut idx = 0;
        while idx < fields.len() {
            let s = fields[idx].value.as_str();
            if s == "--" {
                idx += 1;
                break;
            }
            if s == "--help" {
                if let Some(txt) = prontobox::help::full_help("cd") {
                    let _ = env.system.write_all(Fd::STDOUT, txt.as_bytes()).await;
                } else {
                    let _ = env.system.write_all(Fd::STDOUT, b"Usage: cd [-L|-P] [DIR]\n").await;
                }
                return builtin::Result::new(ExitStatus::SUCCESS);
            }
            if s.starts_with('-') && s.len() > 1 {
                for ch in s[1..].chars() {
                    if ch != 'L' && ch != 'P' {
                        let msg = format!("cd: invalid option -- '{ch}'\n");
                        let _ = env.system.write_all(Fd::STDERR, msg.as_bytes()).await;
                        return builtin::Result::new(ExitStatus::FAILURE);
                    }
                }
                idx += 1;
            } else {
                break;
            }
        }
        if idx + 1 < fields.len() {
            let _ = env.system.write_all(Fd::STDERR, b"cd: too many arguments\n").await;
            return builtin::Result::new(ExitStatus::FAILURE);
        }
        let target = match fields.get(idx).map(|f| f.value.as_str()) {
            None => env.variables.get_scalar("HOME").unwrap_or("/"),
            Some("-") => match env.variables.get_scalar("OLDPWD") {
                Some(p) => p,
                None => {
                    let _ = env.system.write_all(Fd::STDERR, b"cd: OLDPWD not set\n").await;
                    return builtin::Result::new(ExitStatus::FAILURE);
                }
            },
            Some(p) => p,
        };
        let print_new = fields.get(idx).map(|f| f.value.as_str()) == Some("-");
        let old_cwd = env.system.current_virtual_cwd();
        let host_path = normalize_host_rel(&old_cwd, target);

        let (op, data) = env.system.bridge.call(STAT_FOLLOW, host_path.into_bytes()).await;
        if op != ENTRIES {
            let msg = format!("cd: {target}: {}\n", String::from_utf8_lossy(&data));
            let _ = env.system.write_all(Fd::STDERR, msg.as_bytes()).await;
            return builtin::Result::new(ExitStatus::FAILURE);
        }
        let entries = pronto_cli::proto::entries(&data);
        if entries.first().map(|e| e.kind != pronto_cli::proto::DIR).unwrap_or(true) {
            let msg = format!("cd: {target}: Not a directory\n");
            let _ = env.system.write_all(Fd::STDERR, msg.as_bytes()).await;
            return builtin::Result::new(ExitStatus::FAILURE);
        }
        let Some(new_virt) = normalize_virtual(&old_cwd, target) else {
            let msg = format!("cd: {target}: outside working directory\n");
            let _ = env.system.write_all(Fd::STDERR, msg.as_bytes()).await;
            return builtin::Result::new(ExitStatus::FAILURE);
        };

        // Ensure VirtualSystem directory inode exists before calling chdir.
        if new_virt != "/" {
            let placeholder = Rc::new(RefCell::new(yash_env::system::r#virtual::Inode {
                body: yash_env::system::r#virtual::FileBody::Directory { files: Default::default() },
                permissions: yash_env::system::Mode::from_bits_retain(0o755),
            }));
            let _ = env.system.v_sys.state.borrow_mut().file_system.save(&new_virt, placeholder);
        }
        if let Ok(c_virt) = CString::new(new_virt.as_str()) {
            if let Err(e) = env.system.chdir(&c_virt) {
                let msg = format!("cd: {target}: {e}\n");
                let _ = env.system.write_all(Fd::STDERR, msg.as_bytes()).await;
                return builtin::Result::new(ExitStatus::FAILURE);
            }
        }
        let _ = env.variables.get_or_new("OLDPWD", Scope::Global).assign(old_cwd, None);
        let _ = env.variables.get_or_new("PWD", Scope::Global).assign(new_virt.clone(), None);
        if print_new {
            let line = format!("{new_virt}\n");
            let _ = env.system.write_all(Fd::STDOUT, line.as_bytes()).await;
        }
        env.system.sync_cwd_dir().await;
        builtin::Result::new(ExitStatus::SUCCESS)
    })
}

fn populate_env(env: &mut Env<ProntoSystem>, env_vars: &[(String, String)]) {
    env.init_variables();
    for (k, v) in env_vars {
        let mut var = env.variables.get_or_new(k.as_str(), Scope::Global);
        let _ = var.assign(v.clone(), None);
        var.export(true);
    }
    for (name, mut b) in yash_builtin::iter() {
        if b.r#type == yash_env::builtin::Type::Substitutive {
            b.r#type = yash_env::builtin::Type::Mandatory;
        }
        env.builtins.insert(name, b);
    }
    insert_dispatch_builtins!(
        env.builtins,
        ("[", b_bracket),
        ("awk", b_awk),
        ("base64", b_base64),
        ("basename", b_basename),
        ("bc", b_bc),
        ("bunzip2", b_bunzip2),
        ("bzip2", b_bzip2),
        ("cat", b_cat),
        ("chgrp", b_chgrp),
        ("chmod", b_chmod),
        ("chown", b_chown),
        ("cksum", b_cksum),
        ("cmp", b_cmp),
        ("comm", b_comm),
        ("cp", b_cp),
        ("cpio", b_cpio),
        ("cut", b_cut),
        ("date", b_date),
        ("dc", b_dc),
        ("dd", b_dd),
        ("df", b_df),
        ("diff", b_diff),
        ("dirname", b_dirname),
        ("dos2unix", b_dos2unix),
        ("du", b_du),
        ("echo", b_echo),
        ("env", b_env),
        ("expand", b_expand),
        ("expr", b_expr),
        ("find", b_find),
        ("fold", b_fold),
        ("grep", b_grep),
        ("gunzip", b_gunzip),
        ("gzip", b_gzip),
        ("head", b_head),
        ("help", b_help),
        ("hexdump", b_hexdump),
        ("install", b_install),
        ("ln", b_ln),
        ("ls", b_ls),
        ("md5sum", b_md5sum),
        ("mkdir", b_mkdir),
        ("mkfifo", b_mkfifo),
        ("mknod", b_mknod),
        ("mktemp", b_mktemp),
        ("mv", b_mv),
        ("nl", b_nl),
        ("od", b_od),
        ("paste", b_paste),
        ("patch", b_patch),
        ("printenv", b_printenv),
        ("printf", b_printf),
        ("readlink", b_readlink),
        ("realpath", b_realpath),
        ("rev", b_rev),
        ("rm", b_rm),
        ("rmdir", b_rmdir),
        ("sed", b_sed),
        ("seq", b_seq),
        ("sh", b_sh),
        ("sha1sum", b_sha1sum),
        ("sha256sum", b_sha256sum),
        ("sha512sum", b_sha512sum),
        ("shuf", b_shuf),
        ("sleep", b_sleep),
        ("sort", b_sort),
        ("split", b_split),
        ("stat", b_stat),
        ("strings", b_strings),
        ("sync", b_sync),
        ("tac", b_tac),
        ("tail", b_tail),
        ("tar", b_tar),
        ("tee", b_tee),
        ("test", b_test),
        ("time", b_time),
        ("timeout", b_timeout),
        ("touch", b_touch),
        ("tr", b_tr),
        ("truncate", b_truncate),
        ("unexpand", b_unexpand),
        ("uniq", b_uniq),
        ("unix2dos", b_unix2dos),
        ("unxz", b_unxz),
        ("unzip", b_unzip),
        ("usleep", b_usleep),
        ("watch", b_watch),
        ("wc", b_wc),
        ("xargs", b_xargs),
        ("xxd", b_xxd),
        ("xz", b_xz),
        ("yes", b_yes),
        ("zcat", b_zcat),
    );
    env.builtins.insert("cd", Builtin::new(yash_env::builtin::Type::Mandatory, cd_builtin));

    env.any.insert(Box::new(RunReadEvalLoop::<ProntoSystem>(|env, config| {
        Box::pin(async move { read_eval_loop(env, &mut config.into()).await })
    })));
    env.any.insert(Box::new(RunFunction::<ProntoSystem>(|env, function, fields, hook| {
        Box::pin(async move { execute_function_body(env, function, fields, hook).await })
    })));
    env.any.insert(Box::new(IsKeyword::<ProntoSystem>(|_, w| {
        matches!(
            w,
            "!" | "{" | "}" | "case" | "do" | "done" | "elif" | "else" | "esac" | "fi" | "for"
                | "if" | "in" | "then" | "until" | "while"
        )
    })));
    env.any.insert(Box::new(GetPrompt::<ProntoSystem>(|_, _| {
        Box::pin(async { String::new() })
    })));
    env.any.insert(Box::new(RunSignalTrapIfCaught::<ProntoSystem>(|env, signal| {
        Box::pin(async move { yash_semantics::trap::run_trap_if_caught(env, signal).await })
    })));
}

pub async fn run_sh_standalone(
    bridge: &Rc<HostBridge>,
    exec: Executor<'static>,
    args: &[String],
) -> u8 {
    let ctx = StandaloneCtx {
        bridge,
        exec,
        env_overrides: None,
    };
    run_sh_with_ctx(&ctx, args).await
}

pub async fn run_sh_with_ctx(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut env_vars: Vec<(String, String)> = match ctx.env_overrides() {
        Some(vars) => vars.to_vec(),
        None => {
            let (_, raw) = ctx.bridge().call(GET_ENV, Vec::new()).await;
            let slice = if raw.len() > 1 { &raw[1..] } else { &[] };
            slice
                .split(|&b| b == 0)
                .filter(|p| !p.is_empty())
                .filter_map(|p| {
                    let s = String::from_utf8_lossy(p);
                    s.split_once('=').map(|(k, v)| (String::from(k), String::from(v)))
                })
                .collect()
        }
    };
    let _ = &mut env_vars;
    let io = crate::dispatch::CtxGuestIo(ctx);
    let virt_exec = Some(Rc::new(crate::system::WasmExec(ctx.executor())) as Rc<dyn yash_env::system::r#virtual::Executor>);
    let cwd = ctx.cwd();
    run_sh_inner(&io, ctx.bridge(), virt_exec, &cwd, &env_vars, args).await
}

async fn run_sh_inner<I: GuestIo>(
    io: &I,
    bridge: &Rc<HostBridge>,
    virt_exec: Option<Rc<dyn yash_env::system::r#virtual::Executor>>,
    initial_virt_cwd: &str,
    env_vars: &[(String, String)],
    args: &[String],
) -> u8 {
    let mut opt_updates: Vec<(ShellOpt, State)> = Vec::new();
    let mut cmd_mode = false;
    let mut stdin_mode = false;
    let mut i = 0;

    while i < args.len() {
        let a = &args[i];
        if a == "--" || a == "-" {
            i += 1;
            break;
        }
        if a == "--help" {
            if let Some(txt) = prontobox::help::full_help("sh") {
                io.write_stdout(txt.as_bytes()).await;
            }
            return 0;
        }
        if a.starts_with("--") {
            io.write_stderr(prontobox::help::invalid_opt("sh", a).as_bytes()).await;
            return 2;
        }
        let is_plus = a.starts_with('+') && a.len() > 1;
        let is_minus = a.starts_with('-') && a.len() > 1;
        if !is_plus && !is_minus {
            break;
        }
        let mut chars = a[1..].chars();
        while let Some(c) = chars.next() {
            if c == 'o' {
                let rest: String = chars.collect();
                let name = if !rest.is_empty() {
                    rest
                } else {
                    i += 1;
                    let Some(v) = args.get(i) else {
                        io.write_stderr(prontobox::help::missing_arg("sh", if is_plus { "+o" } else { "-o" }).as_bytes()).await;
                        return 2;
                    };
                    v.clone()
                };
                match yash_env::option::parse_long(&name) {
                    Ok((opt, st)) => {
                        let effective = if is_plus { !st } else { st };
                        opt_updates.push((opt, effective));
                    }
                    Err(_) => {
                        io.write_stderr(prontobox::help::invalid_arg("sh", "option", &name).as_bytes()).await;
                        return 2;
                    }
                }
                break;
            }
            if !is_plus && c == 'c' {
                cmd_mode = true;
                continue;
            }
            if !is_plus && c == 's' {
                stdin_mode = true;
                continue;
            }
            match yash_env::option::parse_short(c) {
                Some((opt, st)) if opt.is_modifiable() => {
                    let effective = if is_plus { !st } else { st };
                    opt_updates.push((opt, effective));
                }
                _ => {
                    io.write_stderr(format!("sh: invalid option -- '{}{c}'\n", if is_plus { '+' } else { '-' }).as_bytes()).await;
                    return 2;
                }
            }
        }
        i += 1;
    }

    let (script, arg0, pos_params) = if cmd_mode {
        if i >= args.len() {
            io.write_stderr(b"sh: -c requires an argument\n").await;
            return 2;
        }
        let s = args[i].clone();
        let a0 = args.get(i + 1).cloned().unwrap_or_else(|| String::from("sh"));
        let p = if i + 2 <= args.len() { args[i + 2..].to_vec() } else { Vec::new() };
        (s, a0, p)
    } else if !stdin_mode && i < args.len() {
        let script_path = &args[i];
        let bytes = match io.read_file(script_path).await {
            Ok(b) => b,
            Err(e) => {
                io.write_stderr(format!("sh: {script_path}: {e}\n").as_bytes()).await;
                return 127;
            }
        };
        let s = String::from_utf8_lossy(&bytes).into_owned();
        let a0 = script_path.clone();
        let p = args[i + 1..].to_vec();
        (s, a0, p)
    } else {
        let bytes = match io.read_stdin().await {
            Ok(b) => b,
            Err(e) => {
                io.write_stderr(format!("sh: stdin: {e}\n").as_bytes()).await;
                return 1;
            }
        };
        let s = String::from_utf8_lossy(&bytes).into_owned();
        let p = if stdin_mode && i < args.len() { args[i..].to_vec() } else { Vec::new() };
        (s, String::from("sh"), p)
    };

    let sys = ProntoSystem::new(Executor::new(), Rc::clone(bridge));
    if let Some(ex) = virt_exec {
        sys.v_sys.state.borrow_mut().executor = Some(ex);
    }
    if initial_virt_cwd != "/" {
        let placeholder = Rc::new(RefCell::new(yash_env::system::r#virtual::Inode {
            body: yash_env::system::r#virtual::FileBody::Directory { files: Default::default() },
            permissions: yash_env::system::Mode::from_bits_retain(0o755),
        }));
        let _ = sys.v_sys.state.borrow_mut().file_system.save(initial_virt_cwd, placeholder);
        if let Ok(c) = CString::new(initial_virt_cwd) {
            let _ = sys.chdir(&c);
        }
    }

    let mut env = Env::with_system(sys.clone());
    populate_env(&mut env, env_vars);
    env.arg0 = arg0;
    env.variables.positional_params_mut().values = pos_params;
    let _ = env.variables.get_or_new("PWD", Scope::Global).assign(String::from(initial_virt_cwd), None);
    for (opt, st) in opt_updates {
        env.options.set(opt, st);
    }

    sys.sync_cwd_dir().await;

    let status_cell = Rc::new(RefCell::new(0i32));
    let status_clone = Rc::clone(&status_cell);
    let run_sys = sys.clone();

    run_pronto(&run_sys, async move {
        let ref_env = RefCell::new(&mut env);
        let mut lexer = Lexer::with_code(&script);
        let res = read_eval_loop(&ref_env, &mut lexer).await;
        drop(lexer);
        let e = ref_env.into_inner();
        let code = match res {
            ControlFlow::Continue(()) => e.exit_status.0,
            ControlFlow::Break(Divert::Exit(Some(s))) => s.0,
            ControlFlow::Break(_) => e.exit_status.0,
        };
        *status_clone.borrow_mut() = code;
    })
    .await;

    bridge.sweep_closed_fds();
    bridge.drain_closes().await;
    let commit_failed = bridge.take_commit_failed();
    let _ = (run_command, BridgeIo, ShellIo);
    let mut code = (*status_cell.borrow()).clamp(0, 255) as u8;
    if commit_failed && code == 0 {
        code = 1;
    }
    code
}
