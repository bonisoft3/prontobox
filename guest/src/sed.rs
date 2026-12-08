use crate::dispatch::ExecIo;
use crate::fs_extra::write_file_atomic;
use crate::system::normalize_host_rel;
use regex::{Regex, RegexBuilder};
use std::collections::HashMap;

#[derive(Clone)]
enum Addr {
    Line(usize),
    Last,
    Regex(Regex),
}

#[derive(Clone)]
enum AddrRange {
    All,
    One(Addr),
    Span { start: Addr, end: Addr, active: bool },
}

#[derive(Clone)]
enum CmdKind {
    Subst { re: Regex, repl: String, global: bool, nth: Option<usize>, print: bool },
    Delete,
    DeleteFirst,
    Print,
    PrintFirst,
    Quit(u8),
    QuitSilent(u8),
    AppendText(String),
    InsertText(String),
    ChangeText(String),
    Translit { from: Vec<char>, to: Vec<char> },
    LineNum,
    NextLine,
    AppendNextLine,
    HoldCopy,
    HoldAppend,
    GetCopy,
    GetAppend,
    Exchange,
    Branch(Option<String>),
    BranchIfSub(Option<String>),
    Label(String),
    WriteFile(String),
    ReadFile(String),
    Block(Vec<SedCmd>),
}

#[derive(Clone)]
struct SedCmd {
    range: AddrRange,
    negate: bool,
    kind: CmdKind,
}

fn compile_sed_re(pat: &str, ere: bool, icase: bool) -> Result<Regex, String> {
    let rust_pat = if ere { pat.to_string() } else { bre_to_ere(pat) };
    RegexBuilder::new(&rust_pat)
        .case_insensitive(icase)
        .build()
        .map_err(|e| format!("sed: bad regex '{pat}': {e}"))
}

fn bre_to_ere(pat: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = pat.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            let nxt = chars[i + 1];
            match nxt {
                '(' | ')' | '+' | '?' | '{' | '}' | '|' => out.push(nxt),
                _ => {
                    out.push('\\');
                    out.push(nxt);
                }
            }
            i += 2;
        } else {
            match chars[i] {
                '+' | '?' | '(' | ')' | '{' | '}' | '|' => {
                    out.push('\\');
                    out.push(chars[i]);
                }
                '[' => {
                    out.push('[');
                    i += 1;
                    if i < chars.len() && chars[i] == '^' {
                        out.push('^');
                        i += 1;
                    }
                    if i < chars.len() && chars[i] == ']' {
                        out.push(']');
                        i += 1;
                    }
                    while i < chars.len() && chars[i] != ']' {
                        out.push(chars[i]);
                        i += 1;
                    }
                    if i < chars.len() {
                        out.push(']');
                    }
                }
                other => out.push(other),
            }
            i += 1;
        }
    }
    out
}

fn read_delim(chars: &[char], i: &mut usize, delim: char) -> Result<String, String> {
    let mut out = String::new();
    while *i < chars.len() {
        let c = chars[*i];
        *i += 1;
        if c == delim {
            return Ok(out);
        }
        if c == '\\' && *i < chars.len() {
            let nxt = chars[*i];
            *i += 1;
            if nxt == delim {
                out.push(delim);
            } else if nxt == 'n' {
                out.push('\n');
            } else if nxt == 't' {
                out.push('\t');
            } else {
                out.push('\\');
                out.push(nxt);
            }
        } else {
            out.push(c);
        }
    }
    Err(format!("sed: unterminated delimiter '{delim}'"))
}

fn parse_addr(chars: &[char], i: &mut usize, ere: bool) -> Result<Option<Addr>, String> {
    while *i < chars.len() && matches!(chars[*i], ' ' | '\t') {
        *i += 1;
    }
    if *i >= chars.len() {
        return Ok(None);
    }
    if chars[*i] == '$' {
        *i += 1;
        return Ok(Some(Addr::Last));
    }
    if chars[*i].is_ascii_digit() {
        let mut n = 0usize;
        while *i < chars.len() && chars[*i].is_ascii_digit() {
            n = n * 10 + (chars[*i] as usize - '0' as usize);
            *i += 1;
        }
        return Ok(Some(Addr::Line(n)));
    }
    if chars[*i] == '/' || (chars[*i] == '\\' && *i + 1 < chars.len()) {
        let delim = if chars[*i] == '\\' {
            *i += 1;
            let d = chars[*i];
            *i += 1;
            d
        } else {
            *i += 1;
            '/'
        };
        let pat = read_delim(chars, i, delim)?;
        return Ok(Some(Addr::Regex(compile_sed_re(&pat, ere, false)?)));
    }
    Ok(None)
}

fn parse_script_block(chars: &[char], i: &mut usize, ere: bool, in_block: bool) -> Result<Vec<SedCmd>, String> {
    let mut cmds = Vec::new();
    while *i < chars.len() {
        while *i < chars.len() && matches!(chars[*i], ' ' | '\t' | '\n' | ';') {
            *i += 1;
        }
        if *i >= chars.len() {
            break;
        }
        if in_block && chars[*i] == '}' {
            *i += 1;
            return Ok(cmds);
        }
        if chars[*i] == '#' {
            while *i < chars.len() && chars[*i] != '\n' {
                *i += 1;
            }
            continue;
        }
        let range = match parse_addr(chars, i, ere)? {
            None => AddrRange::All,
            Some(a1) => {
                while *i < chars.len() && matches!(chars[*i], ' ' | '\t') { *i += 1; }
                if *i < chars.len() && chars[*i] == ',' {
                    *i += 1;
                    let a2 = parse_addr(chars, i, ere)?.ok_or("sed: missing second address")?;
                    AddrRange::Span { start: a1, end: a2, active: false }
                } else {
                    AddrRange::One(a1)
                }
            }
        };
        while *i < chars.len() && matches!(chars[*i], ' ' | '\t') { *i += 1; }
        let mut negate = false;
        if *i < chars.len() && chars[*i] == '!' {
            negate = true;
            *i += 1;
            while *i < chars.len() && matches!(chars[*i], ' ' | '\t') { *i += 1; }
        }
        if *i >= chars.len() {
            return Err(String::from("sed: missing command"));
        }
        let ch = chars[*i];
        *i += 1;
        let kind = match ch {
            '{' => CmdKind::Block(parse_script_block(chars, i, ere, true)?),
            'd' => CmdKind::Delete,
            'D' => CmdKind::DeleteFirst,
            'p' => CmdKind::Print,
            'P' => CmdKind::PrintFirst,
            '=' => CmdKind::LineNum,
            'n' => CmdKind::NextLine,
            'N' => CmdKind::AppendNextLine,
            'h' => CmdKind::HoldCopy,
            'H' => CmdKind::HoldAppend,
            'g' => CmdKind::GetCopy,
            'G' => CmdKind::GetAppend,
            'x' => CmdKind::Exchange,
            'q' | 'Q' => {
                while *i < chars.len() && matches!(chars[*i], ' ' | '\t') { *i += 1; }
                let mut code = 0u8;
                if *i < chars.len() && chars[*i].is_ascii_digit() {
                    let mut v = 0u32;
                    while *i < chars.len() && chars[*i].is_ascii_digit() {
                        v = v * 10 + (chars[*i] as u32 - '0' as u32);
                        *i += 1;
                    }
                    code = (v & 0xff) as u8;
                }
                if ch == 'Q' { CmdKind::QuitSilent(code) } else { CmdKind::Quit(code) }
            }
            'a' | 'i' | 'c' => {
                if *i < chars.len() && chars[*i] == '\\' { *i += 1; }
                if *i < chars.len() && matches!(chars[*i], '\n' | ' ') { *i += 1; }
                let mut text = String::new();
                while *i < chars.len() {
                    if chars[*i] == '\\' && *i + 1 < chars.len() && chars[*i + 1] == '\n' {
                        text.push('\n');
                        *i += 2;
                        continue;
                    }
                    if chars[*i] == '\n' {
                        *i += 1;
                        break;
                    }
                    text.push(chars[*i]);
                    *i += 1;
                }
                match ch {
                    'a' => CmdKind::AppendText(text),
                    'i' => CmdKind::InsertText(text),
                    _ => CmdKind::ChangeText(text),
                }
            }
            's' => {
                if *i >= chars.len() { return Err(String::from("sed: missing s delimiter")); }
                let delim = chars[*i];
                *i += 1;
                let pat = read_delim(chars, i, delim)?;
                let repl = read_delim(chars, i, delim)?;
                let mut global = false;
                let mut nth = None;
                let mut print = false;
                let mut icase = false;
                while *i < chars.len() && !matches!(chars[*i], ';' | '\n' | '}' | '#') {
                    match chars[*i] {
                        'g' => { global = true; *i += 1; }
                        'p' => { print = true; *i += 1; }
                        'i' | 'I' => { icase = true; *i += 1; }
                        ' ' | '\t' => { *i += 1; }
                        c if c.is_ascii_digit() => {
                            let mut n = 0usize;
                            while *i < chars.len() && chars[*i].is_ascii_digit() {
                                n = n * 10 + (chars[*i] as usize - '0' as usize);
                                *i += 1;
                            }
                            nth = Some(n);
                        }
                        other => return Err(format!("sed: unknown flag '{other}'")),
                    }
                }
                let re = compile_sed_re(&pat, ere, icase)?;
                CmdKind::Subst { re, repl, global, nth, print }
            }
            'y' => {
                if *i >= chars.len() { return Err(String::from("sed: missing y delimiter")); }
                let delim = chars[*i];
                *i += 1;
                let from: Vec<char> = read_delim(chars, i, delim)?.chars().collect();
                let to: Vec<char> = read_delim(chars, i, delim)?.chars().collect();
                if from.len() != to.len() {
                    return Err(String::from("sed: y transform strings have different lengths"));
                }
                CmdKind::Translit { from, to }
            }
            ':' | 'b' | 't' | 'w' | 'r' => {
                while *i < chars.len() && matches!(chars[*i], ' ' | '\t') { *i += 1; }
                let mut arg = String::new();
                while *i < chars.len() && !matches!(chars[*i], ';' | '\n' | '}') {
                    arg.push(chars[*i]);
                    *i += 1;
                }
                let trimmed = arg.trim().to_string();
                let opt = if trimmed.is_empty() { None } else { Some(trimmed) };
                match ch {
                    ':' => CmdKind::Label(opt.unwrap_or_default()),
                    'b' => CmdKind::Branch(opt),
                    't' => CmdKind::BranchIfSub(opt),
                    'w' => CmdKind::WriteFile(opt.ok_or("sed: missing filename for w")?),
                    _ => CmdKind::ReadFile(opt.ok_or("sed: missing filename for r")?),
                }
            }
            other => return Err(format!("sed: unknown command '{other}'")),
        };
        cmds.push(SedCmd { range, negate, kind });
    }
    if in_block {
        return Err(String::from("sed: unmatched '{'"));
    }
    Ok(cmds)
}

fn addr_matches(addr: &Addr, line: &str, line_no: usize, is_last: bool) -> bool {
    match addr {
        Addr::Line(n) => line_no == *n,
        Addr::Last => is_last,
        Addr::Regex(re) => re.is_match(line),
    }
}

fn match_range(range: &mut AddrRange, negate: bool, line: &str, line_no: usize, is_last: bool) -> bool {
    let raw = match range {
        AddrRange::All => true,
        AddrRange::One(a) => addr_matches(a, line, line_no, is_last),
        AddrRange::Span { start, end, active } => {
            if *active {
                if addr_matches(end, line, line_no, is_last) {
                    *active = false;
                }
                true
            } else if addr_matches(start, line, line_no, is_last) {
                if !matches!(end, Addr::Line(n) if *n <= line_no) && !addr_matches(end, line, line_no, is_last) {
                    *active = true;
                }
                true
            } else {
                false
            }
        }
    };
    if negate { !raw } else { raw }
}

fn expand_repl(repl: &str, caps: &regex::Captures<'_>) -> String {
    let mut out = String::new();
    let chars: Vec<char> = repl.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&' {
            out.push_str(caps.get(0).map(|m| m.as_str()).unwrap_or(""));
            i += 1;
        } else if chars[i] == '\\' && i + 1 < chars.len() {
            let nxt = chars[i + 1];
            if ('0'..='9').contains(&nxt) {
                let idx = (nxt as usize) - ('0' as usize);
                out.push_str(caps.get(idx).map(|m| m.as_str()).unwrap_or(""));
            } else if nxt == 'n' {
                out.push('\n');
            } else if nxt == 't' {
                out.push('\t');
            } else {
                out.push(nxt);
            }
            i += 2;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn apply_subst(pattern: &mut String, re: &Regex, repl: &str, global: bool, nth: Option<usize>) -> bool {
    let mut out = String::new();
    let mut last = 0usize;
    let mut count = 0usize;
    let mut replaced = false;
    for caps in re.captures_iter(pattern) {
        count += 1;
        let m = caps.get(0).unwrap();
        let take = if global {
            nth.map(|k| count >= k).unwrap_or(true)
        } else if let Some(k) = nth {
            count == k
        } else {
            count == 1
        };
        if take {
            out.push_str(&pattern[last..m.start()]);
            out.push_str(&expand_repl(repl, &caps));
            last = m.end();
            replaced = true;
            if !global && nth.is_none() {
                break;
            }
        }
    }
    if replaced {
        out.push_str(&pattern[last..]);
        *pattern = out;
    }
    replaced
}

enum Flow {
    Continue,
    NextCycle,
    Quit(u8),
    Branch(Option<String>),
}

enum ScriptSrc {
    Inline(String),
    File(String),
}

pub async fn run_sed(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut quiet = false;
    let mut ere = false;
    let mut separate = false;
    let mut nul_data = false;
    let mut inplace: Option<String> = None;
    let mut script_srcs: Vec<ScriptSrc> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut i = 0;
    let mut opts_done = false;

    while i < args.len() {
        let a = &args[i];
        if !opts_done && a == "--" {
            opts_done = true;
            i += 1;
            continue;
        }
        if !opts_done && a == "--help" {
            let _ = ctx.write_stdout(prontobox::help::full_help("sed").unwrap_or_default().as_bytes()).await;
            return 0;
        }
        if !opts_done && a.starts_with("--") {
            if a == "--quiet" || a == "--silent" {
                quiet = true;
            } else if a == "--regexp-extended" {
                ere = true;
            } else if a == "--separate" {
                separate = true;
            } else if a == "--null-data" {
                nul_data = true;
            } else if a == "--in-place" {
                inplace = Some(String::new());
            } else if let Some(suf) = a.strip_prefix("--in-place=") {
                inplace = Some(String::from(suf));
            } else if let Some(e) = a.strip_prefix("--expression=") {
                script_srcs.push(ScriptSrc::Inline(String::from(e)));
            } else if a == "--expression" {
                i += 1;
                let Some(e) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("sed", "-e").as_bytes()).await;
                    return 1;
                };
                script_srcs.push(ScriptSrc::Inline(e.clone()));
            } else if let Some(f) = a.strip_prefix("--file=") {
                script_srcs.push(ScriptSrc::File(String::from(f)));
            } else if a == "--file" {
                i += 1;
                let Some(f) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("sed", "-f").as_bytes()).await;
                    return 1;
                };
                script_srcs.push(ScriptSrc::File(f.clone()));
            } else {
                let _ = ctx.write_stderr(prontobox::help::invalid_opt("sed", a).as_bytes()).await;
                return 1;
            }
        } else if !opts_done && a.starts_with('-') && a.len() > 1 {
            let mut chars = a[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    'n' => quiet = true,
                    'E' | 'r' => ere = true,
                    's' => separate = true,
                    'z' => nul_data = true,
                    'i' => {
                        let rest: String = chars.collect();
                        inplace = Some(rest);
                        break;
                    }
                    'e' => {
                        let rest: String = chars.collect();
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(e) = args.get(i) else {
                                let _ = ctx.write_stderr(prontobox::help::missing_arg("sed", "-e").as_bytes()).await;
                                return 1;
                            };
                            e.clone()
                        };
                        script_srcs.push(ScriptSrc::Inline(val));
                        break;
                    }
                    'f' => {
                        let rest: String = chars.collect();
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(f) = args.get(i) else {
                                let _ = ctx.write_stderr(prontobox::help::missing_arg("sed", "-f").as_bytes()).await;
                                return 1;
                            };
                            f.clone()
                        };
                        script_srcs.push(ScriptSrc::File(val));
                        break;
                    }
                    _ => {
                        let _ = ctx.write_stderr(prontobox::help::invalid_short("sed", c).as_bytes()).await;
                        return 1;
                    }
                }
            }
        } else {
            files.push(a.clone());
        }
        i += 1;
    }

    let mut exprs: Vec<String> = Vec::with_capacity(script_srcs.len());
    for src in script_srcs {
        match src {
            ScriptSrc::Inline(e) => exprs.push(e),
            ScriptSrc::File(sf) => match ctx.read_file(&sf).await {
                Ok(bytes) => exprs.push(String::from_utf8_lossy(&bytes).into_owned()),
                Err(e) => {
                    let _ = ctx.write_stderr(format!("sed: {sf}: {e}\n").as_bytes()).await;
                    return 1;
                }
            },
        }
    }
    if exprs.is_empty() {
        if files.is_empty() {
            let _ = ctx.write_stderr(prontobox::help::missing_operand("sed").as_bytes()).await;
            return 1;
        }
        exprs.push(files.remove(0));
    }

    let full_script = exprs.join("\n");
    let script_chars: Vec<char> = full_script.chars().collect();
    let mut parse_pos = 0;
    let base_cmds = match parse_script_block(&script_chars, &mut parse_pos, ere, false) {
        Ok(c) => c,
        Err(e) => {
            let _ = ctx.write_stderr(format!("{e}\n").as_bytes()).await;
            return 1;
        }
    };

    let line_delim = if nul_data { b'\0' } else { b'\n' };
    let targets: Vec<Option<String>> = if files.is_empty() {
        vec![None]
    } else {
        files.into_iter().map(Some).collect()
    };

    let mut exit_code = 0u8;
    if let Some(suf) = inplace {
        for fopt in targets {
            let Some(f) = fopt else {
                let _ = ctx.write_stderr(b"sed: -i requires file operands\n").await;
                return 1;
            };
            let bytes = match ctx.read_file(&f).await {
                Ok(b) => b,
                Err(e) => {
                    let _ = ctx.write_stderr(format!("sed: {f}: {e}\n").as_bytes()).await;
                    exit_code = 1;
                    continue;
                }
            };
            if !suf.is_empty() {
                let bak = normalize_host_rel(&ctx.cwd(), &format!("{f}{suf}"));
                if let Err(e) = write_file_atomic(ctx, &bak, 0o644, &bytes).await {
                    let _ = ctx.write_stderr(format!("sed: {f}{suf}: {e}\n").as_bytes()).await;
                    return 1;
                }
            }
            let (out, q) = run_sed_on_bytes(ctx, base_cmds.clone(), &bytes, quiet, line_delim).await;
            let hf = normalize_host_rel(&ctx.cwd(), &f);
            if let Err(e) = write_file_atomic(ctx, &hf, 0o644, &out).await {
                let _ = ctx.write_stderr(format!("sed: {f}: {e}\n").as_bytes()).await;
                return 1;
            }
            ctx.on_mutated().await;
            if let Some(code) = q {
                return code;
            }
        }
        return exit_code;
    }

    if separate {
        let mut final_code = 0u8;
        for fopt in targets {
            let res = match fopt {
                None => ctx.read_stdin_all().await,
                Some(ref f) if f == "-" => ctx.read_stdin_all().await,
                Some(ref f) => ctx.read_file(f).await,
            };
            let bytes = match res {
                Ok(b) => b,
                Err(e) => {
                    let _ = ctx.write_stderr(format!("sed: {e}\n").as_bytes()).await;
                    return 1;
                }
            };
            let (out, q) = run_sed_on_bytes(ctx, base_cmds.clone(), &bytes, quiet, line_delim).await;
            if !out.is_empty() {
                let _ = ctx.write_stdout(&out).await;
            }
            if let Some(code) = q {
                final_code = code;
                break;
            }
        }
        return final_code;
    }

    let mut all_bytes = Vec::new();
    for fopt in targets {
        let res = match fopt {
            None => ctx.read_stdin_all().await,
            Some(ref f) if f == "-" => ctx.read_stdin_all().await,
            Some(ref f) => ctx.read_file(f).await,
        };
        match res {
            Ok(b) => all_bytes.extend_from_slice(&b),
            Err(e) => {
                let _ = ctx.write_stderr(format!("sed: {e}\n").as_bytes()).await;
                return 1;
            }
        }
    }

    let (out, q) = run_sed_on_bytes(ctx, base_cmds, &all_bytes, quiet, line_delim).await;
    if !out.is_empty() {
        let _ = ctx.write_stdout(&out).await;
    }
    q.unwrap_or(0)
}

async fn run_sed_on_bytes(
    ctx: &dyn ExecIo,
    mut cmds: Vec<SedCmd>,
    input: &[u8],
    quiet: bool,
    delim: u8,
) -> (Vec<u8>, Option<u8>) {
    let mut lines: Vec<(String, bool)> = Vec::new();
    let s = String::from_utf8_lossy(input);
    let mut start = 0usize;
    let bytes = s.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == delim {
            lines.push((String::from(&s[start..idx]), true));
            start = idx + 1;
        }
    }
    if start < bytes.len() {
        lines.push((String::from(&s[start..]), false));
    }

    let mut out = Vec::new();
    let mut hold = String::new();
    let mut write_files: HashMap<String, Vec<u8>> = HashMap::new();
    let mut li = 0usize;
    let mut quit_code = None;

    while li < lines.len() {
        let (mut pattern, mut has_nl) = lines[li].clone();
        let mut appends: Vec<String> = Vec::new();
        let mut supress_auto_print = false;
        let mut did_sub = false;
        let mut restart_same = false;

        let mut pc = 0usize;
        let labels: HashMap<String, usize> = cmds
            .iter()
            .enumerate()
            .filter_map(|(idx, c)| match &c.kind {
                CmdKind::Label(lbl) => Some((lbl.clone(), idx)),
                _ => None,
            })
            .collect();

        while pc < cmds.len() {
            let line_no = li + 1;
            let is_last = li + 1 == lines.len();
            let negate = cmds[pc].negate;
            if !match_range(&mut cmds[pc].range, negate, &pattern, line_no, is_last) {
                pc += 1;
                continue;
            }
            let flow = exec_one_cmd(
                ctx,
                &mut cmds[pc].kind,
                &mut pattern,
                &mut has_nl,
                &mut hold,
                &lines,
                &mut li,
                line_no,
                quiet,
                &mut supress_auto_print,
                &mut did_sub,
                &mut appends,
                &mut out,
                &mut write_files,
            )
            .await;

            match flow {
                Flow::Continue => {
                    pc += 1;
                }
                Flow::NextCycle => {
                    restart_same = true;
                    break;
                }
                Flow::Quit(code) => {
                    quit_code = Some(code);
                    break;
                }
                Flow::Branch(None) => {
                    pc = cmds.len();
                }
                Flow::Branch(Some(lbl)) => {
                    pc = labels.get(&lbl).copied().unwrap_or(cmds.len());
                }
            }
        }

        if restart_same {
            // `D` restarts at top of script with truncated pattern space
            lines[li] = (pattern, has_nl);
            continue;
        }
        if !quiet && !supress_auto_print {
            out.extend_from_slice(pattern.as_bytes());
            if has_nl {
                out.push(delim);
            }
        }
        for app in appends {
            out.extend_from_slice(app.as_bytes());
            out.push(delim);
        }
        if quit_code.is_some() {
            break;
        }
        li += 1;
    }

    for (wf, bytes) in write_files {
        let hp = normalize_host_rel(&ctx.cwd(), &wf);
        let _ = write_file_atomic(ctx, &hp, 0o644, &bytes).await;
    }
    (out, quit_code)
}

#[allow(clippy::too_many_arguments)]
fn exec_one_cmd<'a>(
    ctx: &'a dyn ExecIo,
    kind: &'a mut CmdKind,
    pattern: &'a mut String,
    has_nl: &'a mut bool,
    hold: &'a mut String,
    lines: &'a [(String, bool)],
    li: &'a mut usize,
    line_no: usize,
    quiet: bool,
    suppress_auto: &'a mut bool,
    did_sub: &'a mut bool,
    appends: &'a mut Vec<String>,
    out: &'a mut Vec<u8>,
    write_files: &'a mut HashMap<String, Vec<u8>>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Flow> + 'a>> {
    Box::pin(async move {
        match kind {
            CmdKind::Label(_) => Flow::Continue,
            CmdKind::Branch(lbl) => Flow::Branch(lbl.clone()),
            CmdKind::BranchIfSub(lbl) => {
                if *did_sub {
                    *did_sub = false;
                    Flow::Branch(lbl.clone())
                } else {
                    Flow::Continue
                }
            }
            CmdKind::Subst { re, repl, global, nth, print } => {
                if apply_subst(pattern, re, repl, *global, *nth) {
                    *did_sub = true;
                    if *print {
                        out.extend_from_slice(pattern.as_bytes());
                        if *has_nl { out.push(b'\n'); }
                    }
                }
                Flow::Continue
            }
            CmdKind::Delete => {
                *suppress_auto = true;
                Flow::Branch(None)
            }
            CmdKind::DeleteFirst => {
                if let Some(pos) = pattern.find('\n') {
                    *pattern = String::from(&pattern[pos + 1..]);
                    Flow::NextCycle
                } else {
                    *suppress_auto = true;
                    Flow::Branch(None)
                }
            }
            CmdKind::Print => {
                out.extend_from_slice(pattern.as_bytes());
                if *has_nl { out.push(b'\n'); }
                Flow::Continue
            }
            CmdKind::PrintFirst => {
                let first = pattern.split('\n').next().unwrap_or("");
                out.extend_from_slice(first.as_bytes());
                out.push(b'\n');
                Flow::Continue
            }
            CmdKind::Quit(code) => Flow::Quit(*code),
            CmdKind::QuitSilent(code) => {
                *suppress_auto = true;
                Flow::Quit(*code)
            }
            CmdKind::AppendText(t) => {
                appends.push(t.clone());
                Flow::Continue
            }
            CmdKind::InsertText(t) => {
                out.extend_from_slice(t.as_bytes());
                out.push(b'\n');
                Flow::Continue
            }
            CmdKind::ChangeText(t) => {
                out.extend_from_slice(t.as_bytes());
                out.push(b'\n');
                *suppress_auto = true;
                Flow::Branch(None)
            }
            CmdKind::Translit { from, to } => {
                let mut next = String::with_capacity(pattern.len());
                for ch in pattern.chars() {
                    if let Some(idx) = from.iter().position(|&c| c == ch) {
                        next.push(to[idx]);
                    } else {
                        next.push(ch);
                    }
                }
                *pattern = next;
                Flow::Continue
            }
            CmdKind::LineNum => {
                out.extend_from_slice(format!("{line_no}\n").as_bytes());
                Flow::Continue
            }
            CmdKind::NextLine => {
                if !quiet {
                    out.extend_from_slice(pattern.as_bytes());
                    if *has_nl { out.push(b'\n'); }
                }
                *li += 1;
                if *li >= lines.len() {
                    *suppress_auto = true;
                    Flow::Branch(None)
                } else {
                    let (p, nl) = lines[*li].clone();
                    *pattern = p;
                    *has_nl = nl;
                    Flow::Continue
                }
            }
            CmdKind::AppendNextLine => {
                if *li + 1 >= lines.len() {
                    *suppress_auto = true;
                    Flow::Branch(None)
                } else {
                    *li += 1;
                    let (p, nl) = &lines[*li];
                    pattern.push('\n');
                    pattern.push_str(p);
                    *has_nl = *nl;
                    Flow::Continue
                }
            }
            CmdKind::HoldCopy => { *hold = pattern.clone(); Flow::Continue }
            CmdKind::HoldAppend => { hold.push('\n'); hold.push_str(pattern); Flow::Continue }
            CmdKind::GetCopy => { *pattern = hold.clone(); Flow::Continue }
            CmdKind::GetAppend => { pattern.push('\n'); pattern.push_str(hold); Flow::Continue }
            CmdKind::Exchange => { core::mem::swap(pattern, hold); Flow::Continue }
            CmdKind::WriteFile(path) => {
                let buf = write_files.entry(path.clone()).or_default();
                buf.extend_from_slice(pattern.as_bytes());
                if *has_nl { buf.push(b'\n'); }
                Flow::Continue
            }
            CmdKind::ReadFile(path) => {
                if let Ok(bytes) = ctx.read_file(path).await {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    let trimmed = text.strip_suffix('\n').unwrap_or(&text);
                    appends.push(String::from(trimmed));
                }
                Flow::Continue
            }
            CmdKind::Block(inner) => {
                for sub in inner.iter_mut() {
                    let fl = exec_one_cmd(
                        ctx,
                        &mut sub.kind,
                        pattern,
                        has_nl,
                        hold,
                        lines,
                        li,
                        line_no,
                        quiet,
                        suppress_auto,
                        did_sub,
                        appends,
                        out,
                        write_files,
                    )
                    .await;
                    if !matches!(fl, Flow::Continue) {
                        return fl;
                    }
                }
                Flow::Continue
            }
        }
    })
}
