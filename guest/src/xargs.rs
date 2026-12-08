use crate::dispatch::{run_command, ExecIo};

pub async fn run_xargs(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut max_args: Option<usize> = None;
    let mut max_lines: Option<usize> = None;
    let mut max_chars: Option<usize> = None;
    let mut replace_str: Option<String> = None;
    let mut eof_str: Option<String> = None;
    let mut arg_file: Option<String> = None;
    let mut nul_mode = false;
    let mut delim: Option<u8> = None;
    let mut no_run_if_empty = false;
    let mut trace = false;
    let mut i = 0;
    let mut opts_done = false;

    while i < args.len() {
        let a = &args[i];
        if !opts_done && a == "--" { opts_done = true; i += 1; continue; }
        if !opts_done && a == "--help" {
            let _ = ctx.write_stdout(prontobox::help::full_help("xargs").unwrap_or_default().as_bytes()).await;
            return 0;
        }
        if !opts_done && a.starts_with("--") {
            if a == "--null" {
                nul_mode = true;
            } else if a == "--no-run-if-empty" {
                no_run_if_empty = true;
            } else if a == "--verbose" {
                trace = true;
            } else if a == "--max-args" {
                i += 1;
                let Some(s) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("xargs", "--max-args").as_bytes()).await;
                    return 1;
                };
                max_args = s.parse::<usize>().ok().filter(|&v| v > 0);
                if max_args.is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("xargs", "number", s).as_bytes()).await;
                    return 1;
                }
            } else if let Some(s) = a.strip_prefix("--max-args=") {
                max_args = s.parse::<usize>().ok().filter(|&v| v > 0);
                if max_args.is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("xargs", "number", s).as_bytes()).await;
                    return 1;
                }
            } else if a == "--max-lines" {
                i += 1;
                let Some(s) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("xargs", "--max-lines").as_bytes()).await;
                    return 1;
                };
                max_lines = s.parse::<usize>().ok().filter(|&v| v > 0);
                if max_lines.is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("xargs", "number", s).as_bytes()).await;
                    return 1;
                }
            } else if let Some(s) = a.strip_prefix("--max-lines=") {
                max_lines = s.parse::<usize>().ok().filter(|&v| v > 0);
                if max_lines.is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("xargs", "number", s).as_bytes()).await;
                    return 1;
                }
            } else if a == "--eof" {
                eof_str = None;
            } else if let Some(e) = a.strip_prefix("--eof=") {
                eof_str = if e.is_empty() { None } else { Some(String::from(e)) };
            } else if a == "--arg-file" {
                i += 1;
                let Some(f) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("xargs", "--arg-file").as_bytes()).await;
                    return 1;
                };
                arg_file = Some(f.clone());
            } else if let Some(f) = a.strip_prefix("--arg-file=") {
                arg_file = Some(String::from(f));
            } else if a == "--delimiter" {
                i += 1;
                let Some(d) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("xargs", "--delimiter").as_bytes()).await;
                    return 1;
                };
                delim = Some(parse_xargs_delim(d));
            } else if let Some(d) = a.strip_prefix("--delimiter=") {
                delim = Some(parse_xargs_delim(d));
            } else if a == "--max-chars" {
                i += 1;
                let Some(s) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("xargs", "--max-chars").as_bytes()).await;
                    return 1;
                };
                max_chars = s.parse::<usize>().ok().filter(|&v| v > 0);
                if max_chars.is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("xargs", "number", s).as_bytes()).await;
                    return 1;
                }
            } else if let Some(s) = a.strip_prefix("--max-chars=") {
                max_chars = s.parse::<usize>().ok().filter(|&v| v > 0);
                if max_chars.is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("xargs", "number", s).as_bytes()).await;
                    return 1;
                }
            } else if a == "--max-procs" {
                i += 1;
                let Some(s) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("xargs", "--max-procs").as_bytes()).await;
                    return 1;
                };
                if s.parse::<usize>().ok().filter(|&v| v > 0).is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("xargs", "number", s).as_bytes()).await;
                    return 1;
                }
            } else if let Some(s) = a.strip_prefix("--max-procs=") {
                if s.parse::<usize>().ok().filter(|&v| v > 0).is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("xargs", "number", s).as_bytes()).await;
                    return 1;
                }
            } else {
                let _ = ctx.write_stderr(prontobox::help::invalid_opt("xargs", a).as_bytes()).await;
                return 1;
            }
            i += 1;
        } else if !opts_done && a.starts_with('-') && a.len() > 1 {
            let mut chars = a[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    '0' => nul_mode = true,
                    'r' => no_run_if_empty = true,
                    't' => trace = true,
                    'n' | 'L' | 's' | 'P' => {
                        let rest: String = chars.collect();
                        let opt = format!("-{c}");
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(s) = args.get(i) else {
                                let _ = ctx.write_stderr(prontobox::help::missing_arg("xargs", &opt).as_bytes()).await;
                                return 1;
                            };
                            s.clone()
                        };
                        let parsed = val.parse::<usize>().ok().filter(|&x| x > 0);
                        if parsed.is_none() {
                            let _ = ctx.write_stderr(prontobox::help::invalid_arg("xargs", "number", &val).as_bytes()).await;
                            return 1;
                        }
                        match c {
                            'n' => max_args = parsed,
                            'L' => max_lines = parsed,
                            's' => max_chars = parsed,
                            _ => {}
                        }
                        break;
                    }
                    'I' => {
                        let rest: String = chars.collect();
                        let r = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(s) = args.get(i) else {
                                let _ = ctx.write_stderr(prontobox::help::missing_arg("xargs", "-I").as_bytes()).await;
                                return 1;
                            };
                            s.clone()
                        };
                        replace_str = Some(r);
                        max_lines = Some(1);
                        break;
                    }
                    'E' => {
                        let rest: String = chars.collect();
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(s) = args.get(i) else {
                                let _ = ctx.write_stderr(prontobox::help::missing_arg("xargs", "-E").as_bytes()).await;
                                return 1;
                            };
                            s.clone()
                        };
                        eof_str = if val.is_empty() { None } else { Some(val) };
                        break;
                    }
                    'e' => {
                        let rest: String = chars.collect();
                        eof_str = if rest.is_empty() { None } else { Some(rest) };
                        break;
                    }
                    'a' => {
                        let rest: String = chars.collect();
                        let f = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(s) = args.get(i) else {
                                let _ = ctx.write_stderr(prontobox::help::missing_arg("xargs", "-a").as_bytes()).await;
                                return 1;
                            };
                            s.clone()
                        };
                        arg_file = Some(f);
                        break;
                    }
                    'd' => {
                        let rest: String = chars.collect();
                        let d = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(s) = args.get(i) else {
                                let _ = ctx.write_stderr(prontobox::help::missing_arg("xargs", "-d").as_bytes()).await;
                                return 1;
                            };
                            s.clone()
                        };
                        delim = Some(parse_xargs_delim(&d));
                        break;
                    }
                    _ => {
                        let _ = ctx.write_stderr(prontobox::help::invalid_short("xargs", c).as_bytes()).await;
                        return 1;
                    }
                }
            }
            i += 1;
        } else {
            break;
        }
    }

    let (cmd, base_args) = if i < args.len() {
        (args[i].clone(), args[i + 1..].to_vec())
    } else if let Some(ref repl) = replace_str {
        (String::from("echo"), vec![repl.clone()])
    } else {
        (String::from("echo"), Vec::new())
    };

    let raw = if let Some(ref af) = arg_file {
        match ctx.read_file(af).await {
            Ok(b) => b,
            Err(e) => { let _ = ctx.write_stderr(format!("xargs: {af}: {e}\n").as_bytes()).await; return 1; }
        }
    } else {
        match ctx.read_stdin_all().await {
            Ok(b) => b,
            Err(e) => { let _ = ctx.write_stderr(format!("xargs: stdin: {e}\n").as_bytes()).await; return 1; }
        }
    };

    let mut items: Vec<String> = if nul_mode {
        raw.split(|&b| b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect()
    } else if let Some(d) = delim {
        let mut v: Vec<String> = raw.split(|&b| b == d).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
        if raw.ends_with(&[d]) { v.pop(); }
        v
    } else if replace_str.is_some() || max_lines.is_some() {
        String::from_utf8_lossy(&raw).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
    } else {
        parse_quoted_words(&String::from_utf8_lossy(&raw))
    };
    if !nul_mode && delim.is_none() {
        if let Some(ref eof) = eof_str {
            if let Some(pos) = items.iter().position(|x| x == eof) {
                items.truncate(pos);
            }
        }
    }

    if items.is_empty() {
        if no_run_if_empty {
            return 0;
        }
        return invoke_batch(ctx, &cmd, &base_args, &[], trace).await;
    }

    let mut worst = 0u8;
    if let Some(repl) = replace_str {
        for item in items {
            let substituted: Vec<String> = base_args.iter().map(|a| a.replace(&repl, &item)).collect();
            let code = invoke_batch(ctx, &cmd, &substituted, &[], trace).await;
            if code != 0 { worst = code; }
        }
    } else {
        let step = max_args.or(max_lines).unwrap_or(items.len()).max(1);
        let base_bytes: usize = cmd.len() + 1 + base_args.iter().map(|s| s.len() + 1).sum::<usize>();
        let mut pos = 0;
        while pos < items.len() {
            let mut end = pos + 1;
            let mut used = base_bytes + items[pos].len() + 1;
            while end < items.len() && end - pos < step {
                let next_cost = items[end].len() + 1;
                if let Some(limit) = max_chars {
                    if used + next_cost > limit {
                        break;
                    }
                }
                used += next_cost;
                end += 1;
            }
            let code = invoke_batch(ctx, &cmd, &base_args, &items[pos..end], trace).await;
            if code != 0 { worst = code; }
            pos = end;
        }
    }
    worst
}

async fn invoke_batch(ctx: &dyn ExecIo, cmd: &str, base: &[String], extra: &[String], trace: bool) -> u8 {
    let mut full = Vec::with_capacity(base.len() + extra.len());
    full.extend_from_slice(base);
    full.extend_from_slice(extra);
    if trace {
        let mut msg = String::from(cmd);
        for a in &full { msg.push(' '); msg.push_str(a); }
        msg.push('\n');
        let _ = ctx.write_stderr(msg.as_bytes()).await;
    }
    run_command(ctx, cmd, full).await
}

fn parse_xargs_delim(s: &str) -> u8 {
    match s {
        "\\n" => b'\n',
        "\\t" => b'\t',
        "\\0" => 0,
        _ => s.as_bytes().first().copied().unwrap_or(b'\n'),
    }
}

fn parse_quoted_words(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == q { quote = None; }
            else if c == '\\' && q == '"' { if let Some(n) = chars.next() { cur.push(n); } }
            else { cur.push(c); }
        } else if c.is_whitespace() {
            if in_word { out.push(core::mem::take(&mut cur)); in_word = false; }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
            in_word = true;
        } else if c == '\\' {
            in_word = true;
            if let Some(n) = chars.next() { cur.push(n); }
        } else {
            in_word = true;
            cur.push(c);
        }
    }
    if in_word { out.push(cur); }
    out
}
