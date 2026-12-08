use crate::dispatch::ExecIo;
use crate::fs_extra::write_file_atomic;
use crate::system::normalize_host_rel;

fn parse_size_arg(s: &str) -> Option<usize> {
    if s.is_empty() { return None; }
    let b = s.as_bytes();
    let (ns, mult): (&str, u64) = match b[b.len() - 1] {
        b'b' | b'B' => (&s[..s.len() - 1], 512),
        b'K' | b'k' => (&s[..s.len() - 1], 1024),
        b'M' => (&s[..s.len() - 1], 1024 * 1024),
        b'G' => (&s[..s.len() - 1], 1024 * 1024 * 1024),
        c if c.is_ascii_digit() => (s, 1),
        _ => return None,
    };
    usize::try_from(ns.parse::<u64>().ok()?.checked_mul(mult)?).ok()
}

fn split_suffix(idx: usize, width: usize, numeric: bool) -> String {
    let base = if numeric { 10usize } else { 26usize };
    let first = if numeric { b'0' } else { b'a' };
    let mut rem = idx;
    let mut buf = vec![first; width.max(1)];
    for pos in (0..buf.len()).rev() {
        buf[pos] = first + (rem % base) as u8;
        rem /= base;
    }
    String::from_utf8(buf).unwrap()
}

pub async fn run_split(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut lines_per: Option<usize> = None;
    let mut bytes_per: Option<usize> = None;
    let mut chunks_n: Option<usize> = None;
    let mut numeric = false;
    let mut suffix_len = 2usize;
    let mut add_suffix = String::new();
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    let mut opts_done = false;

    while i < args.len() {
        let a = &args[i];
        if !opts_done && a == "--" { opts_done = true; i += 1; continue; }
        if !opts_done && a == "--help" {
            let _ = ctx.write_stdout(prontobox::help::full_help("split").unwrap_or_default().as_bytes()).await;
            return 0;
        }
        if !opts_done && a.starts_with("--") {
            if a == "--numeric-suffixes" {
                numeric = true;
            } else if a == "--lines" {
                i += 1;
                let Some(s) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("split", "--lines").as_bytes()).await;
                    return 1;
                };
                lines_per = s.parse().ok().filter(|&v| v > 0);
                if lines_per.is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("split", "line count", s).as_bytes()).await;
                    return 1;
                }
            } else if let Some(s) = a.strip_prefix("--lines=") {
                lines_per = s.parse().ok().filter(|&v| v > 0);
                if lines_per.is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("split", "line count", s).as_bytes()).await;
                    return 1;
                }
            } else if a == "--bytes" {
                i += 1;
                let Some(s) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("split", "--bytes").as_bytes()).await;
                    return 1;
                };
                bytes_per = parse_size_arg(s).filter(|&v| v > 0);
                if bytes_per.is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("split", "byte count", s).as_bytes()).await;
                    return 1;
                }
            } else if let Some(s) = a.strip_prefix("--bytes=") {
                bytes_per = parse_size_arg(s).filter(|&v| v > 0);
                if bytes_per.is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("split", "byte count", s).as_bytes()).await;
                    return 1;
                }
            } else if a == "--number" {
                i += 1;
                let Some(s) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("split", "--number").as_bytes()).await;
                    return 1;
                };
                chunks_n = s.parse().ok().filter(|&v| v > 0);
                if chunks_n.is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("split", "chunks", s).as_bytes()).await;
                    return 1;
                }
            } else if let Some(s) = a.strip_prefix("--number=") {
                chunks_n = s.parse().ok().filter(|&v| v > 0);
                if chunks_n.is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("split", "chunks", s).as_bytes()).await;
                    return 1;
                }
            } else if a == "--suffix-length" {
                i += 1;
                let Some(s) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("split", "--suffix-length").as_bytes()).await;
                    return 1;
                };
                let Some(n) = s.parse::<usize>().ok().filter(|&v| v > 0) else {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("split", "suffix length", s).as_bytes()).await;
                    return 1;
                };
                suffix_len = n;
            } else if let Some(s) = a.strip_prefix("--suffix-length=") {
                let Some(n) = s.parse::<usize>().ok().filter(|&v| v > 0) else {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("split", "suffix length", s).as_bytes()).await;
                    return 1;
                };
                suffix_len = n;
            } else if a == "--additional-suffix" {
                i += 1;
                let Some(s) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("split", "--additional-suffix").as_bytes()).await;
                    return 1;
                };
                add_suffix = s.clone();
            } else if let Some(s) = a.strip_prefix("--additional-suffix=") {
                add_suffix = String::from(s);
            } else {
                let _ = ctx.write_stderr(prontobox::help::invalid_opt("split", a).as_bytes()).await;
                return 1;
            }
        } else if !opts_done && a.starts_with('-') && a.len() > 1 {
            let mut chars = a[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    'd' => numeric = true,
                    'l' | 'b' | 'n' | 'a' => {
                        let rest: String = chars.collect();
                        let opt = format!("-{c}");
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(s) = args.get(i) else {
                                let _ = ctx.write_stderr(prontobox::help::missing_arg("split", &opt).as_bytes()).await;
                                return 1;
                            };
                            s.clone()
                        };
                        match c {
                            'l' => {
                                lines_per = val.parse().ok().filter(|&v| v > 0);
                                if lines_per.is_none() {
                                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("split", "line count", &val).as_bytes()).await;
                                    return 1;
                                }
                            }
                            'b' => {
                                bytes_per = parse_size_arg(&val).filter(|&v| v > 0);
                                if bytes_per.is_none() {
                                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("split", "byte count", &val).as_bytes()).await;
                                    return 1;
                                }
                            }
                            'n' => {
                                chunks_n = val.parse().ok().filter(|&v| v > 0);
                                if chunks_n.is_none() {
                                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("split", "chunks", &val).as_bytes()).await;
                                    return 1;
                                }
                            }
                            _ => {
                                let Some(n) = val.parse::<usize>().ok().filter(|&v| v > 0) else {
                                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("split", "suffix length", &val).as_bytes()).await;
                                    return 1;
                                };
                                suffix_len = n;
                            }
                        }
                        break;
                    }
                    _ => {
                        let _ = ctx.write_stderr(prontobox::help::invalid_short("split", c).as_bytes()).await;
                        return 1;
                    }
                }
            }
        } else {
            positional.push(a.clone());
        }
        i += 1;
    }

    let in_file = positional.first().cloned();
    let prefix = positional.get(1).cloned().unwrap_or_else(|| String::from("x"));

    let raw = match in_file.as_deref() {
        None | Some("-") => match ctx.read_stdin_all().await {
            Ok(b) => b,
            Err(e) => { let _ = ctx.write_stderr(format!("split: {e}\n").as_bytes()).await; return 1; }
        },
        Some(p) => match ctx.read_file(p).await {
            Ok(b) => b,
            Err(e) => { let _ = ctx.write_stderr(format!("split: {p}: {e}\n").as_bytes()).await; return 1; }
        },
    };

    let mut pieces: Vec<Vec<u8>> = Vec::new();
    if let Some(bs) = bytes_per {
        for c in raw.chunks(bs) { pieces.push(c.to_vec()); }
    } else if let Some(nc) = chunks_n {
        let sz = (raw.len() + nc - 1) / nc;
        let step = sz.max(1);
        for k in 0..nc {
            let s = k * step;
            let e = (s + step).min(raw.len());
            pieces.push(if s < raw.len() { raw[s..e].to_vec() } else { Vec::new() });
        }
    } else {
        let lp = lines_per.unwrap_or(1000);
        let mut start = 0usize;
        let mut count = 0usize;
        for (idx, &b) in raw.iter().enumerate() {
            if b == b'\n' {
                count += 1;
                if count == lp {
                    pieces.push(raw[start..=idx].to_vec());
                    start = idx + 1;
                    count = 0;
                }
            }
        }
        if start < raw.len() { pieces.push(raw[start..].to_vec()); }
    }

    for (idx, data) in pieces.into_iter().enumerate() {
        let name = format!("{prefix}{}{add_suffix}", split_suffix(idx, suffix_len, numeric));
        let hp = normalize_host_rel(&ctx.cwd(), &name);
        if let Err(e) = write_file_atomic(ctx, &hp, 0o644, &data).await {
            let _ = ctx.write_stderr(format!("split: {name}: {e}\n").as_bytes()).await;
            return 1;
        }
    }
    ctx.on_mutated().await;
    0
}

fn convert_crlf(bytes: &[u8], to_dos: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if to_dos {
            if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                out.extend_from_slice(b"\r\n");
                i += 2;
            } else if bytes[i] == b'\n' {
                out.extend_from_slice(b"\r\n");
                i += 1;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        } else if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

pub async fn run_dos2unix(ctx: &dyn ExecIo, args: &[String], mut to_dos: bool) -> u8 {
    let who = if to_dos { "unix2dos" } else { "dos2unix" };
    let mut newfile = false;
    let mut files = Vec::new();
    let mut opts_done = false;
    for a in args {
        if !opts_done && a == "--" { opts_done = true; continue; }
        if !opts_done && a == "--help" {
            let _ = ctx.write_stdout(prontobox::help::full_help(who).unwrap_or_default().as_bytes()).await;
            return 0;
        }
        if !opts_done && a.starts_with("--") {
            let _ = ctx.write_stderr(prontobox::help::invalid_opt(who, a).as_bytes()).await;
            return 1;
        } else if !opts_done && a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    'u' => to_dos = false,
                    'd' => to_dos = true,
                    'n' => newfile = true,
                    'k' | 'q' | 'o' => {}
                    _ => {
                        let _ = ctx.write_stderr(prontobox::help::invalid_short(who, c).as_bytes()).await;
                        return 1;
                    }
                }
            }
        } else {
            files.push(a.clone());
        }
    }
    if newfile {
        if files.is_empty() || files.len() % 2 != 0 {
            let _ = ctx.write_stderr(format!("{who}: -n requires INFILE OUTFILE pairs\n").as_bytes()).await;
            return 1;
        }
        for pair in files.chunks_exact(2) {
            let raw = match ctx.read_file(&pair[0]).await {
                Ok(b) => b,
                Err(e) => { let _ = ctx.write_stderr(format!("{who}: {}: {e}\n", pair[0]).as_bytes()).await; return 1; }
            };
            let conv = convert_crlf(&raw, to_dos);
            let hp = normalize_host_rel(&ctx.cwd(), &pair[1]);
            if let Err(e) = write_file_atomic(ctx, &hp, 0o644, &conv).await {
                let _ = ctx.write_stderr(format!("{who}: {}: {e}\n", pair[1]).as_bytes()).await;
                return 1;
            }
        }
        ctx.on_mutated().await;
        0
    } else if files.is_empty() {
        match ctx.read_stdin_all().await {
            Ok(b) => {
                let conv = convert_crlf(&b, to_dos);
                let _ = ctx.write_stdout(&conv).await;
                0
            }
            Err(e) => { let _ = ctx.write_stderr(format!("{who}: {e}\n").as_bytes()).await; 1 }
        }
    } else {
        let mut mutated = false;
        for f in files {
            if f == "-" {
                match ctx.read_stdin_all().await {
                    Ok(b) => {
                        let conv = convert_crlf(&b, to_dos);
                        let _ = ctx.write_stdout(&conv).await;
                    }
                    Err(e) => { let _ = ctx.write_stderr(format!("{who}: {e}\n").as_bytes()).await; return 1; }
                }
                continue;
            }
            let raw = match ctx.read_file(&f).await {
                Ok(b) => b,
                Err(e) => { let _ = ctx.write_stderr(format!("{who}: {f}: {e}\n").as_bytes()).await; return 1; }
            };
            let conv = convert_crlf(&raw, to_dos);
            let hp = normalize_host_rel(&ctx.cwd(), &f);
            if let Err(e) = write_file_atomic(ctx, &hp, 0o644, &conv).await {
                let _ = ctx.write_stderr(format!("{who}: {f}: {e}\n").as_bytes()).await;
                return 1;
            }
            mutated = true;
        }
        if mutated { ctx.on_mutated().await; }
        0
    }
}
