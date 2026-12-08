use crate::bridge::HostBridge;
use crate::dispatch::{run_command, ExecIo};
use crate::system::{host_parent_dir, normalize_host_rel};
use pronto_cli::proto::{
    entries, handle_from, CHOWN, CLOSE_FILE, COMMIT_TEMP, DIR, ENTRIES, ERROR, FILE, GET_ENV,
    META_ATIME, META_MODE, META_MTIME, MKDIR, OPEN_READ, READ_FILE, SET_META, STAT, STAT_FOLLOW,
    TEMP_CREATE, WRITE_FILE,
};
use prontobox::common::ModeSpec;
use prontobox::help;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use yash_executor::Executor;

pub(crate) async fn ensure_dir_parents(ctx: &dyn ExecIo, host_dir: &str, mode: u32) -> Result<(), String> {
    if host_dir.is_empty() || host_dir == "." {
        return Ok(());
    }
    let mut cur = String::new();
    for seg in host_dir.split('/').filter(|s| !s.is_empty() && *s != ".") {
        if !cur.is_empty() {
            cur.push('/');
        }
        cur.push_str(seg);
        let (sop, sdata) = ctx.bridge().call(STAT_FOLLOW, cur.as_bytes().to_vec()).await;
        if sop == ENTRIES {
            if entries(&sdata).first().map(|e| e.kind != DIR).unwrap_or(true) {
                return Err(format!("'{cur}' exists and is not a directory"));
            }
            continue;
        }
        let mut mreq = Vec::with_capacity(4 + cur.len());
        mreq.extend_from_slice(&mode.to_le_bytes());
        mreq.extend_from_slice(cur.as_bytes());
        let (mop, mdata) = ctx.bridge().call(MKDIR, mreq).await;
        if mop == ERROR {
            return Err(String::from_utf8_lossy(&mdata).into_owned());
        }
    }
    Ok(())
}

pub(crate) async fn write_file_atomic_opt(
    ctx: &dyn ExecIo,
    host_path: &str,
    mode: u32,
    bytes: &[u8],
    no_replace: bool,
) -> Result<(), String> {
    let parent = host_parent_dir(host_path);
    let mut treq = Vec::with_capacity(4 + parent.len());
    treq.extend_from_slice(&mode.to_le_bytes());
    treq.extend_from_slice(parent.as_bytes());
    let (top, tdata) = ctx.bridge().call(TEMP_CREATE, treq).await;
    if top == ERROR {
        return Err(String::from_utf8_lossy(&tdata).into_owned());
    }
    let handle = handle_from(&tdata).unwrap_or(0);
    for chunk in bytes.chunks(1 << 20) {
        let mut wreq = Vec::with_capacity(4 + chunk.len());
        wreq.extend_from_slice(&handle.to_le_bytes());
        wreq.extend_from_slice(chunk);
        let (wop, wdata) = ctx.bridge().call(WRITE_FILE, wreq).await;
        if wop == ERROR {
            let _ = ctx.bridge().call(CLOSE_FILE, handle.to_le_bytes().to_vec()).await;
            return Err(String::from_utf8_lossy(&wdata).into_owned());
        }
    }
    let mut creq = Vec::with_capacity(24 + host_path.len());
    creq.extend_from_slice(&handle.to_le_bytes());
    creq.push(if no_replace { pronto_cli::proto::COMMIT_NO_REPLACE } else { 0 });
    creq.push(FILE);
    creq.extend_from_slice(&0u64.to_le_bytes());
    creq.extend_from_slice(&0u64.to_le_bytes());
    creq.extend_from_slice(&(host_path.len() as u16).to_le_bytes());
    creq.extend_from_slice(host_path.as_bytes());
    let (cop, cdata) = ctx.bridge().call(COMMIT_TEMP, creq).await;
    if cop == ERROR || cdata.first().copied().unwrap_or(0) != 0 {
        return Err(String::from_utf8_lossy(&cdata[1.min(cdata.len())..]).into_owned());
    }
    Ok(())
}

pub(crate) async fn write_file_atomic(
    ctx: &dyn ExecIo,
    host_path: &str,
    mode: u32,
    bytes: &[u8],
) -> Result<(), String> {
    write_file_atomic_opt(ctx, host_path, mode, bytes, false).await
}

pub async fn run_install(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut dir_mode = false;
    let mut mk_parents = false;
    let mut preserve = false;
    let mut compare = false;
    let mut verbose = false;
    let mut no_target_dir = false;
    let mut mode: u32 = 0o755;
    let mut uid: i32 = -1;
    let mut gid: i32 = -1;
    let mut target_dir: Option<String> = None;
    let mut operands = Vec::new();
    let mut opts_done = false;
    let mut i = 0;

    while i < args.len() {
        let a = &args[i];
        if !opts_done && a == "--" {
            opts_done = true;
            i += 1;
            continue;
        }
        if !opts_done && a == "--help" {
            if let Some(txt) = help::full_help("install") {
                let _ = ctx.write_stdout(txt.as_bytes()).await;
            }
            return 0;
        }
        if !opts_done && a.starts_with("--") {
            if a == "--directory" {
                dir_mode = true;
            } else if a == "--preserve-timestamps" {
                preserve = true;
            } else if a == "--verbose" {
                verbose = true;
            } else if a == "--no-target-directory" {
                no_target_dir = true;
            } else if a == "--compare" {
                compare = true;
            } else if a == "--strip" {
                let _ = ctx.write_stderr(help::try_help("install", "stripping is not supported (--strip)").as_bytes()).await;
                return 1;
            } else if let Some(v) = a.strip_prefix("--mode=") {
                let Some(spec) = ModeSpec::parse(v) else {
                    let _ = ctx.write_stderr(help::invalid_arg("install", "mode", v).as_bytes()).await;
                    return 1;
                };
                mode = spec.apply(mode, dir_mode);
            } else if a == "--mode" {
                i += 1;
                let Some(v) = args.get(i) else {
                    let _ = ctx.write_stderr(help::missing_arg("install", "--mode").as_bytes()).await;
                    return 1;
                };
                let Some(spec) = ModeSpec::parse(v) else {
                    let _ = ctx.write_stderr(help::invalid_arg("install", "mode", v).as_bytes()).await;
                    return 1;
                };
                mode = spec.apply(mode, dir_mode);
            } else if let Some(v) = a.strip_prefix("--owner=") {
                let Ok(n) = v.parse::<i32>() else {
                    let _ = ctx.write_stderr(help::invalid_arg("install", "owner", v).as_bytes()).await;
                    return 1;
                };
                uid = n;
            } else if a == "--owner" {
                i += 1;
                let Some(v) = args.get(i) else {
                    let _ = ctx.write_stderr(help::missing_arg("install", "--owner").as_bytes()).await;
                    return 1;
                };
                let Ok(n) = v.parse::<i32>() else {
                    let _ = ctx.write_stderr(help::invalid_arg("install", "owner", v).as_bytes()).await;
                    return 1;
                };
                uid = n;
            } else if let Some(v) = a.strip_prefix("--group=") {
                let Ok(n) = v.parse::<i32>() else {
                    let _ = ctx.write_stderr(help::invalid_arg("install", "group", v).as_bytes()).await;
                    return 1;
                };
                gid = n;
            } else if a == "--group" {
                i += 1;
                let Some(v) = args.get(i) else {
                    let _ = ctx.write_stderr(help::missing_arg("install", "--group").as_bytes()).await;
                    return 1;
                };
                let Ok(n) = v.parse::<i32>() else {
                    let _ = ctx.write_stderr(help::invalid_arg("install", "group", v).as_bytes()).await;
                    return 1;
                };
                gid = n;
            } else if let Some(v) = a.strip_prefix("--target-directory=") {
                target_dir = Some(String::from(v));
            } else if a == "--target-directory" {
                i += 1;
                let Some(v) = args.get(i) else {
                    let _ = ctx.write_stderr(help::missing_arg("install", "--target-directory").as_bytes()).await;
                    return 1;
                };
                target_dir = Some(v.clone());
            } else {
                let _ = ctx.write_stderr(help::invalid_opt("install", a).as_bytes()).await;
                return 1;
            }
            i += 1;
            continue;
        }
        if !opts_done && a.starts_with('-') && a.len() > 1 {
            let mut chars = a[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    'd' => dir_mode = true,
                    'D' => mk_parents = true,
                    'p' => preserve = true,
                    'v' => verbose = true,
                    'T' => no_target_dir = true,
                    'C' => compare = true,
                    'c' => {}
                    's' => {
                        let _ = ctx.write_stderr(help::try_help("install", "stripping is not supported (-s)").as_bytes()).await;
                        return 1;
                    }
                    'm' => {
                        let rest: String = chars.collect();
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                let _ = ctx.write_stderr(help::missing_arg("install", "-m").as_bytes()).await;
                                return 1;
                            };
                            v.clone()
                        };
                        let Some(spec) = ModeSpec::parse(&val) else {
                            let _ = ctx.write_stderr(help::invalid_arg("install", "mode", &val).as_bytes()).await;
                            return 1;
                        };
                        mode = spec.apply(mode, dir_mode);
                        break;
                    }
                    'o' => {
                        let rest: String = chars.collect();
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                let _ = ctx.write_stderr(help::missing_arg("install", "-o").as_bytes()).await;
                                return 1;
                            };
                            v.clone()
                        };
                        let Ok(n) = val.parse::<i32>() else {
                            let _ = ctx.write_stderr(help::invalid_arg("install", "owner", &val).as_bytes()).await;
                            return 1;
                        };
                        uid = n;
                        break;
                    }
                    'g' => {
                        let rest: String = chars.collect();
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                let _ = ctx.write_stderr(help::missing_arg("install", "-g").as_bytes()).await;
                                return 1;
                            };
                            v.clone()
                        };
                        let Ok(n) = val.parse::<i32>() else {
                            let _ = ctx.write_stderr(help::invalid_arg("install", "group", &val).as_bytes()).await;
                            return 1;
                        };
                        gid = n;
                        break;
                    }
                    't' => {
                        let rest: String = chars.collect();
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                let _ = ctx.write_stderr(help::missing_arg("install", "-t").as_bytes()).await;
                                return 1;
                            };
                            v.clone()
                        };
                        target_dir = Some(val);
                        break;
                    }
                    _ => {
                        let _ = ctx.write_stderr(help::invalid_short("install", c).as_bytes()).await;
                        return 1;
                    }
                }
            }
        } else {
            operands.push(a.clone());
        }
        i += 1;
    }

    if dir_mode {
        if operands.is_empty() {
            let _ = ctx.write_stderr(help::missing_operand("install").as_bytes()).await;
            return 1;
        }
        for d in &operands {
            let hd = normalize_host_rel(&ctx.cwd(), d);
            if let Err(e) = ensure_dir_parents(ctx, &hd, mode).await {
                let _ = ctx.write_stderr(format!("install: cannot create '{d}': {e}\n").as_bytes()).await;
                return 1;
            }
            if verbose {
                let _ = ctx.write_stdout(format!("install: creating directory '{d}'\n").as_bytes()).await;
            }
        }
        ctx.on_mutated().await;
        return 0;
    }

    if let Some(td) = target_dir {
        if no_target_dir {
            let _ = ctx.write_stderr(help::try_help("install", "cannot combine --target-directory (-t) and --no-target-directory (-T)").as_bytes()).await;
            return 1;
        }
        if operands.is_empty() {
            let _ = ctx.write_stderr(help::missing_operand("install").as_bytes()).await;
            return 1;
        }
        let htd = normalize_host_rel(&ctx.cwd(), &td);
        if mk_parents {
            if let Err(e) = ensure_dir_parents(ctx, &htd, 0o755).await {
                let _ = ctx.write_stderr(format!("install: '{td}': {e}\n").as_bytes()).await;
                return 1;
            }
        }
        let pairs: Vec<(String, String)> = operands
            .iter()
            .map(|src| {
                let base = src.trim_end_matches('/').rsplit('/').next().unwrap_or(src);
                (src.clone(), format!("{}/{}", td.trim_end_matches('/'), base))
            })
            .collect();
        return install_pairs(ctx, pairs, false, preserve, compare, verbose, mode, uid, gid).await;
    }

    if operands.is_empty() {
        let _ = ctx.write_stderr(help::missing_operand("install").as_bytes()).await;
        return 1;
    }
    if operands.len() == 1 {
        let _ = ctx.write_stderr(help::try_help("install", &format!("missing destination file operand after '{}'", operands[0])).as_bytes()).await;
        return 1;
    }
    let pairs: Vec<(String, String)> = if no_target_dir {
        if operands.len() > 2 {
            let _ = ctx.write_stderr(help::try_help("install", &format!("extra operand '{}'", operands[2])).as_bytes()).await;
            return 1;
        }
        vec![(operands[0].clone(), operands[1].clone())]
    } else if operands.len() == 2 {
        let dest = &operands[1];
        let hdest = normalize_host_rel(&ctx.cwd(), dest);
        let (sop, sdata) = ctx.bridge().call(STAT_FOLLOW, hdest.into_bytes()).await;
        if sop == ENTRIES && entries(&sdata).first().map(|e| e.kind == DIR).unwrap_or(false) {
            let base = operands[0].trim_end_matches('/').rsplit('/').next().unwrap_or(&operands[0]);
            vec![(operands[0].clone(), format!("{}/{}", dest.trim_end_matches('/'), base))]
        } else {
            vec![(operands[0].clone(), dest.clone())]
        }
    } else {
        let dest = operands.last().unwrap().clone();
        let hdest = normalize_host_rel(&ctx.cwd(), &dest);
        let (sop, sdata) = ctx.bridge().call(STAT_FOLLOW, hdest.into_bytes()).await;
        if sop != ENTRIES || entries(&sdata).first().map(|e| e.kind != DIR).unwrap_or(true) {
            let _ = ctx.write_stderr(format!("install: target '{dest}' is not a directory\n").as_bytes()).await;
            return 1;
        }
        operands[..operands.len() - 1]
            .iter()
            .map(|src| {
                let base = src.trim_end_matches('/').rsplit('/').next().unwrap_or(src);
                (src.clone(), format!("{}/{}", dest.trim_end_matches('/'), base))
            })
            .collect()
    };

    install_pairs(ctx, pairs, mk_parents, preserve, compare, verbose, mode, uid, gid).await
}

#[allow(clippy::too_many_arguments)]
async fn install_pairs(
    ctx: &dyn ExecIo,
    pairs: Vec<(String, String)>,
    mk_parents: bool,
    preserve: bool,
    compare: bool,
    verbose: bool,
    mode: u32,
    uid: i32,
    gid: i32,
) -> u8 {
    let mut mutated = false;
    for (src, dst) in pairs {
        let hsrc = normalize_host_rel(&ctx.cwd(), &src);
        let (sop, sdata) = ctx.bridge().call(STAT_FOLLOW, hsrc.into_bytes()).await;
        if sop != ENTRIES {
            let _ = ctx.write_stderr(format!("install: cannot stat '{src}': {}\n", String::from_utf8_lossy(&sdata)).as_bytes()).await;
            return 1;
        }
        let st = entries(&sdata).into_iter().next().unwrap();
        let bytes = match ctx.read_file(&src).await {
            Ok(b) => b,
            Err(e) => {
                let _ = ctx.write_stderr(format!("install: cannot read '{src}': {e}\n").as_bytes()).await;
                return 1;
            }
        };
        let hdst = normalize_host_rel(&ctx.cwd(), &dst);
        if compare {
            let (dop, ddata) = ctx.bridge().call(STAT, hdst.clone().into_bytes()).await;
            if dop == ENTRIES {
                if let Some(dent) = entries(&ddata).into_iter().next() {
                    if dent.kind == pronto_cli::proto::FILE
                        && (dent.mode & 0o7777) == mode
                        && (uid < 0 || dent.uid as i32 == uid)
                        && (gid < 0 || dent.gid as i32 == gid)
                        && ctx.read_file(&dst).await.ok().as_deref() == Some(bytes.as_slice())
                    {
                        continue;
                    }
                }
            }
        }
        if mk_parents {
            let parent = host_parent_dir(&hdst);
            if let Err(e) = ensure_dir_parents(ctx, parent, 0o755).await {
                let _ = ctx.write_stderr(format!("install: '{dst}': {e}\n").as_bytes()).await;
                return 1;
            }
        }
        if let Err(e) = write_file_atomic(ctx, &hdst, mode, &bytes).await {
            let _ = ctx.write_stderr(format!("install: cannot write '{dst}': {e}\n").as_bytes()).await;
            return 1;
        }
        mutated = true;
        let meta_flags = META_MODE | if preserve { META_ATIME | META_MTIME } else { 0 };
        let mut mreq = Vec::with_capacity(21 + hdst.len());
        mreq.push(meta_flags);
        mreq.extend_from_slice(&mode.to_le_bytes());
        mreq.extend_from_slice(&st.atime.to_le_bytes());
        mreq.extend_from_slice(&st.mtime.to_le_bytes());
        mreq.extend_from_slice(hdst.as_bytes());
        let _ = ctx.bridge().call(SET_META, mreq).await;
        if uid >= 0 || gid >= 0 {
            let mut creq = Vec::with_capacity(9 + hdst.len());
            creq.push(0);
            creq.extend_from_slice(&uid.to_le_bytes());
            creq.extend_from_slice(&gid.to_le_bytes());
            creq.extend_from_slice(hdst.as_bytes());
            let (cop, cdata) = ctx.bridge().call(CHOWN, creq).await;
            if cop == ERROR {
                let _ = ctx.write_stderr(format!("install: chown '{dst}': {}\n", String::from_utf8_lossy(&cdata)).as_bytes()).await;
                return 1;
            }
        }
        if verbose {
            let _ = ctx.write_stdout(format!("'{src}' -> '{dst}'\n").as_bytes()).await;
        }
    }
    if mutated { ctx.on_mutated().await; }
    0
}

fn parse_dd_num(s: &str) -> Option<usize> {
    if s.is_empty() {
        return None;
    }
    let (num_s, mult): (&str, u64) = if let Some(r) = s.strip_suffix("kB") {
        (r, 1000)
    } else if let Some(r) = s.strip_suffix("MB") {
        (r, 1_000_000)
    } else if let Some(r) = s.strip_suffix("GB") {
        (r, 1_000_000_000)
    } else {
        match s.as_bytes()[s.len() - 1] {
            b'c' => (&s[..s.len() - 1], 1),
            b'w' => (&s[..s.len() - 1], 2),
            b'b' => (&s[..s.len() - 1], 512),
            b'K' | b'k' => (&s[..s.len() - 1], 1024),
            b'M' => (&s[..s.len() - 1], 1024 * 1024),
            b'G' => (&s[..s.len() - 1], 1024 * 1024 * 1024),
            _ => (s, 1),
        }
    };
    let v: u64 = num_s.parse().ok()?;
    usize::try_from(v.checked_mul(mult)?).ok()
}

pub async fn run_dd(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut if_path: Option<String> = None;
    let mut of_path: Option<String> = None;
    let mut ibs = 512usize;
    let mut obs = 512usize;
    let mut count: Option<usize> = None;
    let mut skip = 0usize;
    let mut seek = 0usize;
    let mut notrunc = false;
    let mut ucase = false;
    let mut lcase = false;
    let mut swab = false;
    let mut conv_sync = false;
    let mut noerror = false;
    let mut status_none = false;
    let mut status_noxfer = false;

    for a in args {
        if a == "--help" {
            if let Some(txt) = help::full_help("dd") {
                let _ = ctx.write_stdout(txt.as_bytes()).await;
            }
            return 0;
        }
        let Some((k, v)) = a.split_once('=') else {
            let _ = ctx.write_stderr(help::try_help("dd", &format!("unrecognized operand '{a}'")).as_bytes()).await;
            return 1;
        };
        match k {
            "if" => if_path = Some(String::from(v)),
            "of" => of_path = Some(String::from(v)),
            "bs" => {
                let Some(n) = parse_dd_num(v) else {
                    let _ = ctx.write_stderr(help::invalid_arg("dd", "number", v).as_bytes()).await;
                    return 1;
                };
                if n == 0 {
                    let _ = ctx.write_stderr(help::invalid_arg("dd", "block size", v).as_bytes()).await;
                    return 1;
                }
                ibs = n;
                obs = n;
            }
            "ibs" => {
                let Some(n) = parse_dd_num(v) else {
                    let _ = ctx.write_stderr(help::invalid_arg("dd", "number", v).as_bytes()).await;
                    return 1;
                };
                if n == 0 {
                    let _ = ctx.write_stderr(help::invalid_arg("dd", "ibs", v).as_bytes()).await;
                    return 1;
                }
                ibs = n;
            }
            "obs" => {
                let Some(n) = parse_dd_num(v) else {
                    let _ = ctx.write_stderr(help::invalid_arg("dd", "number", v).as_bytes()).await;
                    return 1;
                };
                if n == 0 {
                    let _ = ctx.write_stderr(help::invalid_arg("dd", "obs", v).as_bytes()).await;
                    return 1;
                }
                obs = n;
            }
            "count" => {
                let Some(n) = parse_dd_num(v) else {
                    let _ = ctx.write_stderr(help::invalid_arg("dd", "number", v).as_bytes()).await;
                    return 1;
                };
                count = Some(n);
            }
            "skip" | "iseek" => {
                let Some(n) = parse_dd_num(v) else {
                    let _ = ctx.write_stderr(help::invalid_arg("dd", "number", v).as_bytes()).await;
                    return 1;
                };
                skip = n;
            }
            "seek" | "oseek" => {
                let Some(n) = parse_dd_num(v) else {
                    let _ = ctx.write_stderr(help::invalid_arg("dd", "number", v).as_bytes()).await;
                    return 1;
                };
                seek = n;
            }
            "conv" => {
                for item in v.split(',') {
                    match item {
                        "notrunc" => notrunc = true,
                        "ucase" => ucase = true,
                        "lcase" => lcase = true,
                        "swab" => swab = true,
                        "sync" => conv_sync = true,
                        "noerror" => noerror = true,
                        _ => {
                            let _ = ctx.write_stderr(help::invalid_arg("dd", "conversion", item).as_bytes()).await;
                            return 1;
                        }
                    }
                }
            }
            "iflag" | "oflag" => {
                for item in v.split(',') {
                    if !matches!(item, "fullblock" | "nonblock" | "append" | "sync" | "dsync" | "nocreat" | "excl") {
                        let _ = ctx.write_stderr(help::invalid_arg("dd", "flag", item).as_bytes()).await;
                        return 1;
                    }
                }
            }
            "status" => match v {
                "none" => status_none = true,
                "noxfer" => status_noxfer = true,
                "progress" => {}
                _ => {
                    let _ = ctx.write_stderr(help::invalid_arg("dd", "status level", v).as_bytes()).await;
                    return 1;
                }
            },
            _ => {
                let _ = ctx.write_stderr(help::try_help("dd", &format!("unrecognized operand '{a}'")).as_bytes()).await;
                return 1;
            }
        }
    }

    let raw_in = if let Some(ref p) = if_path {
        let hp = normalize_host_rel(&ctx.cwd(), p);
        let (oop, odata) = ctx.bridge().call(OPEN_READ, hp.into_bytes()).await;
        if oop == ERROR {
            let _ = ctx.write_stderr(format!("dd: failed to open '{p}': {}\n", String::from_utf8_lossy(&odata)).as_bytes()).await;
            return 1;
        }
        let h = handle_from(&odata).unwrap_or(0);
        let mut buf = Vec::new();
        let mut read_failed: Option<String> = None;
        loop {
            let (rop, rdata) = ctx.bridge().call(READ_FILE, h.to_le_bytes().to_vec()).await;
            if rop == ERROR {
                read_failed = Some(String::from_utf8_lossy(&rdata).into_owned());
                break;
            }
            if rdata.is_empty() {
                break;
            }
            buf.extend_from_slice(&rdata);
        }
        let _ = ctx.bridge().call(CLOSE_FILE, h.to_le_bytes().to_vec()).await;
        if let Some(e) = read_failed {
            if !noerror {
                let _ = ctx.write_stderr(format!("dd: error reading '{p}': {e}\n").as_bytes()).await;
                return 1;
            }
        }
        buf
    } else {
        match ctx.read_stdin_all().await {
            Ok(b) => b,
            Err(e) => {
                let _ = ctx.write_stderr(format!("dd: stdin: {e}\n").as_bytes()).await;
                return 1;
            }
        }
    };

    let skip_bytes = skip.saturating_mul(ibs);
    let slice = if skip_bytes >= raw_in.len() { &[][..] } else { &raw_in[skip_bytes..] };
    let mut rec_in_full = 0usize;
    let mut rec_in_part = 0usize;
    let mut out_data = Vec::new();
    let max_blocks = count.unwrap_or(usize::MAX);

    let mut off = 0usize;
    while rec_in_full + rec_in_part < max_blocks && off < slice.len() {
        let end = (off + ibs).min(slice.len());
        let chunk = &slice[off..end];
        if chunk.len() == ibs {
            rec_in_full += 1;
        } else {
            rec_in_part += 1;
        }
        let mut blk = chunk.to_vec();
        if conv_sync && blk.len() < ibs {
            blk.resize(ibs, 0);
        }
        out_data.extend_from_slice(&blk);
        off = end;
    }

    if swab {
        for pair in out_data.chunks_exact_mut(2) {
            pair.swap(0, 1);
        }
    }
    if ucase {
        for b in &mut out_data {
            b.make_ascii_uppercase();
        }
    } else if lcase {
        for b in &mut out_data {
            b.make_ascii_lowercase();
        }
    }

    let rec_out_full = out_data.len() / obs;
    let rec_out_part = usize::from(out_data.len() % obs != 0);
    let seek_bytes = seek.saturating_mul(obs);

    if let Some(ref p) = of_path {
        let hp = normalize_host_rel(&ctx.cwd(), p);
        let mut final_bytes = if notrunc {
            ctx.read_file(p).await.unwrap_or_default()
        } else {
            Vec::new()
        };
        if final_bytes.len() < seek_bytes + out_data.len() {
            final_bytes.resize(seek_bytes + out_data.len(), 0);
        }
        final_bytes[seek_bytes..seek_bytes + out_data.len()].copy_from_slice(&out_data);
        if let Err(e) = write_file_atomic(ctx, &hp, 0o644, &final_bytes).await {
            let _ = ctx.write_stderr(format!("dd: failed to write '{p}': {e}\n").as_bytes()).await;
            return 1;
        }
        ctx.on_mutated().await;
    } else {
        if seek_bytes > 0 {
            let zeros = vec![0u8; seek_bytes];
            if ctx.write_stdout(&zeros).await.is_err() {
                return 0;
            }
        }
        if !out_data.is_empty() && ctx.write_stdout(&out_data).await.is_err() {
            return 0;
        }
    }

    if !status_none {
        let report = if status_noxfer {
            format!("{rec_in_full}+{rec_in_part} records in\n{rec_out_full}+{rec_out_part} records out\n")
        } else {
            format!(
                "{rec_in_full}+{rec_in_part} records in\n{rec_out_full}+{rec_out_part} records out\n{} bytes copied\n",
                out_data.len()
            )
        };
        let _ = ctx.write_stderr(report.as_bytes()).await;
    }
    0
}

fn normalize_virtual_dir(cwd: &str, raw: &str) -> Option<String> {
    let mut stack: Vec<&str> = if raw.starts_with('/') {
        Vec::new()
    } else {
        cwd.split('/').filter(|s| !s.is_empty() && *s != ".").collect()
    };
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." { continue; }
        if seg == ".." {
            stack.pop()?;
        } else {
            stack.push(seg);
        }
    }
    Some(if stack.is_empty() { String::from("/") } else { format!("/{}", stack.join("/")) })
}

fn split_env_string(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut esc = false;
    for ch in s.chars() {
        if esc {
            cur.push(ch);
            in_word = true;
            esc = false;
        } else if ch == '\\' && quote != Some('\'') {
            esc = true;
            in_word = true;
        } else if Some(ch) == quote {
            quote = None;
            in_word = true;
        } else if quote.is_none() && (ch == '\'' || ch == '"') {
            quote = Some(ch);
            in_word = true;
        } else if quote.is_none() && ch.is_ascii_whitespace() {
            if in_word {
                out.push(core::mem::take(&mut cur));
                in_word = false;
            }
        } else {
            cur.push(ch);
            in_word = true;
        }
    }
    if in_word {
        out.push(cur);
    }
    out
}

pub async fn run_env(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut ignore_env = false;
    let mut nul = false;
    let mut chdir_to: Option<String> = None;
    let mut unsets: Vec<String> = Vec::new();
    let mut assigns: Vec<(String, String)> = Vec::new();
    let mut expanded_args: Vec<String> = args.to_vec();
    let mut i = 0;
    let mut opts_done = false;

    while i < expanded_args.len() {
        let a = expanded_args[i].clone();
        if !opts_done && a == "--" {
            opts_done = true;
            i += 1;
            continue;
        }
        if !opts_done && a == "--help" && assigns.is_empty() {
            if let Some(txt) = help::full_help("env") {
                let _ = ctx.write_stdout(txt.as_bytes()).await;
            }
            return 0;
        }
        if !opts_done && a == "-" && assigns.is_empty() {
            ignore_env = true;
            i += 1;
            continue;
        }
        if !opts_done && a.starts_with("--") && assigns.is_empty() {
            if a == "--ignore-environment" {
                ignore_env = true;
            } else if a == "--null" {
                nul = true;
            } else if let Some(v) = a.strip_prefix("--unset=") {
                unsets.push(String::from(v));
            } else if a == "--unset" {
                i += 1;
                let Some(name) = expanded_args.get(i) else {
                    let _ = ctx.write_stderr(help::missing_arg("env", "--unset").as_bytes()).await;
                    return 125;
                };
                unsets.push(name.clone());
            } else if let Some(d) = a.strip_prefix("--chdir=") {
                chdir_to = Some(String::from(d));
            } else if a == "--chdir" {
                i += 1;
                let Some(d) = expanded_args.get(i) else {
                    let _ = ctx.write_stderr(help::missing_arg("env", "--chdir").as_bytes()).await;
                    return 125;
                };
                chdir_to = Some(d.clone());
            } else if let Some(s) = a.strip_prefix("--split-string=") {
                let extra = split_env_string(s);
                expanded_args.splice(i + 1..i + 1, extra);
            } else {
                let _ = ctx.write_stderr(help::invalid_opt("env", &a).as_bytes()).await;
                return 125;
            }
            i += 1;
            continue;
        }
        if !opts_done && a.starts_with('-') && a.len() > 1 && assigns.is_empty() {
            let mut chars = a[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    'i' => ignore_env = true,
                    '0' => nul = true,
                    'u' => {
                        let rest: String = chars.collect();
                        let name = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(n) = expanded_args.get(i) else {
                                let _ = ctx.write_stderr(help::missing_arg("env", "-u").as_bytes()).await;
                                return 125;
                            };
                            n.clone()
                        };
                        unsets.push(name);
                        break;
                    }
                    'C' => {
                        let rest: String = chars.collect();
                        let d = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(n) = expanded_args.get(i) else {
                                let _ = ctx.write_stderr(help::missing_arg("env", "-C").as_bytes()).await;
                                return 125;
                            };
                            n.clone()
                        };
                        chdir_to = Some(d);
                        break;
                    }
                    'S' => {
                        let rest: String = chars.collect();
                        let raw_s = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(n) = expanded_args.get(i) else {
                                let _ = ctx.write_stderr(help::missing_arg("env", "-S").as_bytes()).await;
                                return 125;
                            };
                            n.clone()
                        };
                        let extra = split_env_string(&raw_s);
                        expanded_args.splice(i + 1..i + 1, extra);
                        break;
                    }
                    _ => {
                        let _ = ctx.write_stderr(help::invalid_short("env", c).as_bytes()).await;
                        return 125;
                    }
                }
            }
            i += 1;
            continue;
        }
        if let Some((k, v)) = a.split_once('=') {
            assigns.push((String::from(k), String::from(v)));
            i += 1;
        } else {
            break;
        }
    }

    let mut env_list: Vec<(String, String)> = if ignore_env {
        Vec::new()
    } else if let Some(ov) = ctx.env_overrides() {
        ov.to_vec()
    } else {
        let (_, raw) = ctx.bridge().call(GET_ENV, Vec::new()).await;
        let slice = if raw.len() > 1 { &raw[1..] } else { &[] };
        slice
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .filter_map(|s| {
                let text = String::from_utf8_lossy(s);
                text.split_once('=').map(|(k, v)| (String::from(k), String::from(v)))
            })
            .collect()
    };

    env_list.retain(|(k, _)| !unsets.contains(k));
    for (k, v) in assigns {
        if let Some(pos) = env_list.iter().position(|(ek, _)| ek == &k) {
            env_list[pos].1 = v;
        } else {
            env_list.push((k, v));
        }
    }

    let target_cwd = if let Some(ref dir) = chdir_to {
        let base_cwd = ctx.cwd();
        let host_dir = normalize_host_rel(&base_cwd, dir);
        let (sop, sdata) = ctx.bridge().call(STAT_FOLLOW, host_dir.into_bytes()).await;
        if sop != ENTRIES || entries(&sdata).first().map(|e| e.kind != DIR).unwrap_or(true) {
            let _ = ctx.write_stderr(format!("env: cannot change directory to '{dir}'\n").as_bytes()).await;
            return 125;
        }
        let Some(virt) = normalize_virtual_dir(&base_cwd, dir) else {
            let _ = ctx.write_stderr(format!("env: cannot change directory to '{dir}': outside working directory\n").as_bytes()).await;
            return 125;
        };
        virt
    } else {
        ctx.cwd()
    };

    if i >= expanded_args.len() {
        let sep = if nul { "\0" } else { "\n" };
        let mut out = String::new();
        for (k, v) in &env_list {
            out.push_str(k);
            out.push('=');
            out.push_str(v);
            out.push_str(sep);
        }
        let _ = ctx.write_stdout(out.as_bytes()).await;
        return 0;
    }

    struct EnvCtx<'a> {
        inner: &'a dyn ExecIo,
        cwd_override: String,
        vars: Vec<(String, String)>,
    }
    impl ExecIo for EnvCtx<'_> {
        fn cwd(&self) -> String { self.cwd_override.clone() }
        fn env_overrides(&self) -> Option<&[(String, String)]> { Some(&self.vars) }
        fn bridge(&self) -> &Rc<HostBridge> { self.inner.bridge() }
        fn executor(&self) -> Executor<'static> { self.inner.executor() }
        fn read_stdin_chunk(&self, max: usize) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + '_>> {
            self.inner.read_stdin_chunk(max)
        }
        fn read_stdin_all(&self) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + '_>> {
            self.inner.read_stdin_all()
        }
        fn read_file<'a>(&'a self, path: &'a str) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + 'a>> {
            let cwd = self.cwd_override.clone();
            let bridge = self.inner.bridge();
            Box::pin(async move {
                let hp = normalize_host_rel(&cwd, path);
                crate::guest_io::bridge_read_file(bridge, &hp).await
            })
        }
        fn write_stdout<'a>(&'a self, data: &'a [u8]) -> Pin<Box<dyn Future<Output = Result<(), String>> + 'a>> {
            self.inner.write_stdout(data)
        }
        fn write_stderr<'a>(&'a self, data: &'a [u8]) -> Pin<Box<dyn Future<Output = Result<(), String>> + 'a>> {
            self.inner.write_stderr(data)
        }
        fn on_mutated(&self) -> Pin<Box<dyn Future<Output = ()> + '_>> {
            self.inner.on_mutated()
        }
    }

    let sub_ctx = EnvCtx { inner: ctx, cwd_override: target_cwd, vars: env_list };
    run_command(&sub_ctx, &expanded_args[i], expanded_args[i + 1..].to_vec()).await
}
