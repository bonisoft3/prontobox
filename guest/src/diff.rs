use crate::guest_io::{collect_recursive, GuestIo};
use pronto_cli::proto::DIR;
use prontobox::help;
use similar::{DiffOp, TextDiff};

#[derive(Clone, Copy)]
struct DiffOpts<'a> {
    brief: bool,
    context: usize,
    ignore_case: bool,
    ignore_all_ws: bool,
    ignore_ws_change: bool,
    ignore_blank: bool,
    report_identical: bool,
    label_a: Option<&'a str>,
    label_b: Option<&'a str>,
}

fn normalize_line(line: &[u8], opts: DiffOpts<'_>) -> Vec<u8> {
    let mut out = if opts.ignore_all_ws {
        line.iter().copied().filter(|b| !b.is_ascii_whitespace()).collect()
    } else if opts.ignore_ws_change {
        let mut acc = Vec::with_capacity(line.len());
        let mut in_ws = false;
        let mut e = line.len();
        while e > 0 && line[e - 1].is_ascii_whitespace() {
            e -= 1;
        }
        for &b in &line[..e] {
            if b.is_ascii_whitespace() {
                if !in_ws {
                    acc.push(b' ');
                    in_ws = true;
                }
            } else {
                in_ws = false;
                acc.push(b);
            }
        }
        acc
    } else {
        line.to_vec()
    };
    if opts.ignore_case {
        out.make_ascii_lowercase();
    }
    out
}

fn split_lines_nl(data: &[u8]) -> (Vec<&[u8]>, bool) {
    if data.is_empty() {
        return (Vec::new(), false);
    }
    let no_nl = !data.ends_with(b"\n");
    let trimmed = data.strip_suffix(b"\n").unwrap_or(data);
    (trimmed.split(|&b| b == b'\n').collect(), no_nl)
}

fn format_hunk_range(start_0: usize, len: usize) -> String {
    if len == 1 {
        format!("{}", start_0 + 1)
    } else if len == 0 {
        format!("{start_0},0")
    } else {
        format!("{},{len}", start_0 + 1)
    }
}

fn render_unified(
    a_lines: &[&[u8]],
    a_no_nl: bool,
    b_lines: &[&[u8]],
    b_no_nl: bool,
    a_norm: &[Vec<u8>],
    b_norm: &[Vec<u8>],
    name_a: &str,
    name_b: &str,
    opts: DiffOpts<'_>,
) -> Option<Vec<u8>> {
    let a_refs: Vec<&[u8]> = a_norm.iter().map(Vec::as_slice).collect();
    let b_refs: Vec<&[u8]> = b_norm.iter().map(Vec::as_slice).collect();
    let diff = TextDiff::from_slices(&a_refs, &b_refs);
    let groups = diff.grouped_ops(opts.context);

    let mut body = Vec::new();
    let mut has_diff = false;
    for group in groups {
        if opts.ignore_blank {
            let only_blank = group.iter().all(|op| match *op {
                DiffOp::Equal { .. } => true,
                DiffOp::Delete { old_index, old_len, .. } => {
                    (old_index..old_index + old_len).all(|k| a_lines[k].iter().all(u8::is_ascii_whitespace))
                }
                DiffOp::Insert { new_index, new_len, .. } => {
                    (new_index..new_index + new_len).all(|k| b_lines[k].iter().all(u8::is_ascii_whitespace))
                }
                DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                    (old_index..old_index + old_len).all(|k| a_lines[k].iter().all(u8::is_ascii_whitespace))
                        && (new_index..new_index + new_len).all(|k| b_lines[k].iter().all(u8::is_ascii_whitespace))
                }
            });
            if only_blank {
                continue;
            }
        }
        let first = group.first()?;
        let last = group.last()?;
        let old_start = match *first {
            DiffOp::Equal { old_index, .. } | DiffOp::Delete { old_index, .. } | DiffOp::Insert { old_index, .. } | DiffOp::Replace { old_index, .. } => old_index,
        };
        let new_start = match *first {
            DiffOp::Equal { new_index, .. } | DiffOp::Delete { new_index, .. } | DiffOp::Insert { new_index, .. } | DiffOp::Replace { new_index, .. } => new_index,
        };
        let old_end = match *last {
            DiffOp::Equal { old_index, len, .. } => old_index + len,
            DiffOp::Delete { old_index, old_len, .. } | DiffOp::Replace { old_index, old_len, .. } => old_index + old_len,
            DiffOp::Insert { old_index, .. } => old_index,
        };
        let new_end = match *last {
            DiffOp::Equal { new_index, len, .. } => new_index + len,
            DiffOp::Insert { new_index, new_len, .. } | DiffOp::Replace { new_index, new_len, .. } => new_index + new_len,
            DiffOp::Delete { new_index, .. } => new_index,
        };
        let any_change = group.iter().any(|op| !matches!(op, DiffOp::Equal { .. }))
            || (old_end == a_lines.len() && new_end == b_lines.len() && a_no_nl != b_no_nl);
        if !any_change {
            continue;
        }
        has_diff = true;
        body.extend_from_slice(
            format!(
                "@@ -{} +{} @@\n",
                format_hunk_range(old_start, old_end - old_start),
                format_hunk_range(new_start, new_end - new_start),
            )
            .as_bytes(),
        );
        for op in group {
            match op {
                DiffOp::Equal { old_index, new_index, len } => {
                    for offset in 0..len {
                        let k = old_index + offset;
                        body.push(b' ');
                        body.extend_from_slice(a_lines[k]);
                        body.push(b'\n');
                        if k + 1 == a_lines.len() && a_no_nl {
                            body.extend_from_slice(b"\\ No newline at end of file\n");
                        }
                        let _ = new_index;
                    }
                }
                DiffOp::Delete { old_index, old_len, .. } => {
                    for k in old_index..old_index + old_len {
                        body.push(b'-');
                        body.extend_from_slice(a_lines[k]);
                        body.push(b'\n');
                        if k + 1 == a_lines.len() && a_no_nl {
                            body.extend_from_slice(b"\\ No newline at end of file\n");
                        }
                    }
                }
                DiffOp::Insert { new_index, new_len, .. } => {
                    for k in new_index..new_index + new_len {
                        body.push(b'+');
                        body.extend_from_slice(b_lines[k]);
                        body.push(b'\n');
                        if k + 1 == b_lines.len() && b_no_nl {
                            body.extend_from_slice(b"\\ No newline at end of file\n");
                        }
                    }
                }
                DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                    for k in old_index..old_index + old_len {
                        body.push(b'-');
                        body.extend_from_slice(a_lines[k]);
                        body.push(b'\n');
                        if k + 1 == a_lines.len() && a_no_nl {
                            body.extend_from_slice(b"\\ No newline at end of file\n");
                        }
                    }
                    for k in new_index..new_index + new_len {
                        body.push(b'+');
                        body.extend_from_slice(b_lines[k]);
                        body.push(b'\n');
                        if k + 1 == b_lines.len() && b_no_nl {
                            body.extend_from_slice(b"\\ No newline at end of file\n");
                        }
                    }
                }
            }
        }
    }
    if !has_diff && !a_norm.is_empty() && a_norm == b_norm && a_no_nl != b_no_nl && !opts.ignore_ws_change && !opts.ignore_all_ws {
        has_diff = true;
        let last_old = a_lines.len().saturating_sub(1);
        let ctx_s = last_old.saturating_sub(opts.context.saturating_sub(1));
        body.extend_from_slice(
            format!(
                "@@ -{} +{} @@\n",
                format_hunk_range(ctx_s, a_lines.len() - ctx_s),
                format_hunk_range(ctx_s, b_lines.len() - ctx_s),
            )
            .as_bytes(),
        );
        for k in ctx_s..last_old {
            body.push(b' ');
            body.extend_from_slice(a_lines[k]);
            body.push(b'\n');
        }
        body.push(b'-');
        body.extend_from_slice(a_lines[last_old]);
        body.push(b'\n');
        if a_no_nl {
            body.extend_from_slice(b"\\ No newline at end of file\n");
        }
        body.push(b'+');
        body.extend_from_slice(b_lines[last_old]);
        body.push(b'\n');
        if b_no_nl {
            body.extend_from_slice(b"\\ No newline at end of file\n");
        }
    }
    if !has_diff {
        return None;
    }
    let la = opts.label_a.unwrap_or(name_a);
    let lb = opts.label_b.unwrap_or(name_b);
    let mut out = Vec::with_capacity(la.len() + lb.len() + body.len() + 16);
    out.extend_from_slice(format!("--- {la}\n+++ {lb}\n").as_bytes());
    out.extend_from_slice(&body);
    Some(out)
}

async fn diff_pair<I: GuestIo>(
    io: &I,
    a_bytes: &[u8],
    b_bytes: &[u8],
    name_a: &str,
    name_b: &str,
    opts: DiffOpts<'_>,
) -> u8 {
    let ignore_exact = opts.ignore_case || opts.ignore_all_ws || opts.ignore_ws_change || opts.ignore_blank;
    if !ignore_exact && a_bytes == b_bytes {
        if opts.report_identical {
            io.write_stdout(format!("Files {name_a} and {name_b} are identical\n").as_bytes()).await;
        }
        return 0;
    }

    let (a_lines, a_no_nl) = split_lines_nl(a_bytes);
    let (b_lines, b_no_nl) = split_lines_nl(b_bytes);
    let a_norm: Vec<Vec<u8>> = a_lines.iter().map(|l| normalize_line(l, opts)).collect();
    let b_norm: Vec<Vec<u8>> = b_lines.iter().map(|l| normalize_line(l, opts)).collect();
    let nl_diff = a_no_nl != b_no_nl && !opts.ignore_ws_change && !opts.ignore_all_ws;

    if a_norm == b_norm && !nl_diff {
        if opts.report_identical {
            io.write_stdout(format!("Files {name_a} and {name_b} are identical\n").as_bytes()).await;
        }
        return 0;
    }

    let rendered = render_unified(&a_lines, a_no_nl, &b_lines, b_no_nl, &a_norm, &b_norm, name_a, name_b, opts);
    let Some(diff_out) = rendered else {
        if opts.report_identical {
            io.write_stdout(format!("Files {name_a} and {name_b} are identical\n").as_bytes()).await;
        }
        return 0;
    };

    if opts.brief {
        io.write_stdout(format!("Files {name_a} and {name_b} differ\n").as_bytes()).await;
        return 1;
    }
    io.write_stdout(&diff_out).await;
    1
}

pub async fn run_diff<I: GuestIo>(io: &I, args: &[String]) -> u8 {
    let mut brief = false;
    let mut context = 3usize;
    let mut ignore_case = false;
    let mut ignore_all_ws = false;
    let mut ignore_ws_change = false;
    let mut ignore_blank = false;
    let mut recursive = false;
    let mut new_file = false;
    let mut report_identical = false;
    let mut labels: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut literal = false;
    let mut i = 0;

    while i < args.len() {
        let a = &args[i];
        if !literal && a == "--" {
            literal = true;
            i += 1;
            continue;
        }
        if !literal && a == "--help" {
            if let Some(txt) = help::full_help("diff") {
                io.write_stdout(txt.as_bytes()).await;
            }
            return 0;
        }
        if !literal && a.starts_with("--") {
            if a == "--unified" {
                context = 3;
            } else if let Some(v) = a.strip_prefix("--unified=") {
                let Ok(n) = v.parse::<usize>() else {
                    io.write_stderr(help::invalid_arg("diff", "context length", v).as_bytes()).await;
                    return 2;
                };
                context = n;
            } else if a == "--brief" {
                brief = true;
            } else if a == "--ignore-case" {
                ignore_case = true;
            } else if a == "--ignore-space-change" {
                ignore_ws_change = true;
            } else if a == "--ignore-all-space" {
                ignore_all_ws = true;
            } else if a == "--ignore-blank-lines" {
                ignore_blank = true;
            } else if a == "--recursive" {
                recursive = true;
            } else if a == "--new-file" {
                new_file = true;
            } else if a == "--report-identical-files" {
                report_identical = true;
            } else if let Some(v) = a.strip_prefix("--label=") {
                labels.push(String::from(v));
            } else if a == "--label" {
                i += 1;
                let Some(v) = args.get(i) else {
                    io.write_stderr(help::missing_arg("diff", "--label").as_bytes()).await;
                    return 2;
                };
                labels.push(v.clone());
            } else {
                io.write_stderr(help::invalid_opt("diff", a).as_bytes()).await;
                return 2;
            }
            i += 1;
            continue;
        }
        if !literal && a.starts_with('-') && a.len() > 1 {
            let mut chars = a[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    'u' => {}
                    'q' => brief = true,
                    'i' => ignore_case = true,
                    'b' => ignore_ws_change = true,
                    'w' => ignore_all_ws = true,
                    'B' => ignore_blank = true,
                    'r' => recursive = true,
                    'N' => new_file = true,
                    's' => report_identical = true,
                    'U' => {
                        let rest: String = chars.collect();
                        let val = if rest.is_empty() {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                io.write_stderr(help::missing_arg("diff", "-U").as_bytes()).await;
                                return 2;
                            };
                            v.clone()
                        } else {
                            rest
                        };
                        let Ok(n) = val.parse::<usize>() else {
                            io.write_stderr(help::invalid_arg("diff", "context length", &val).as_bytes()).await;
                            return 2;
                        };
                        context = n;
                        break;
                    }
                    'L' => {
                        let rest: String = chars.collect();
                        let val = if rest.is_empty() {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                io.write_stderr(help::missing_arg("diff", "-L").as_bytes()).await;
                                return 2;
                            };
                            v.clone()
                        } else {
                            rest
                        };
                        labels.push(val);
                        break;
                    }
                    _ => {
                        io.write_stderr(help::invalid_short("diff", c).as_bytes()).await;
                        return 2;
                    }
                }
            }
        } else {
            files.push(a.clone());
        }
        i += 1;
    }

    if files.len() < 2 {
        io.write_stderr(help::missing_operand("diff").as_bytes()).await;
        return 2;
    }
    if files.len() > 2 {
        io.write_stderr(help::try_help("diff", &format!("extra operand '{}'", files[2])).as_bytes()).await;
        return 2;
    }

    let opts = DiffOpts {
        brief,
        context,
        ignore_case,
        ignore_all_ws,
        ignore_ws_change,
        ignore_blank,
        report_identical,
        label_a: labels.first().map(String::as_str),
        label_b: labels.get(1).map(String::as_str),
    };

    if recursive && files[0] != "-" && files[1] != "-" {
        let sa = io.stat_entry(&files[0], true).await;
        let sb = io.stat_entry(&files[1], true).await;
        if let (Ok(ea), Ok(eb)) = (&sa, &sb) {
            if ea.kind == DIR && eb.kind == DIR {
                let wa = match collect_recursive(io, &files[0], true).await {
                    Ok(w) => w,
                    Err(e) => {
                        io.write_stderr(format!("diff: {}: {e}\n", files[0]).as_bytes()).await;
                        return 2;
                    }
                };
                if let Some(e) = wa.errors.first() {
                    io.write_stderr(format!("diff: {e}\n").as_bytes()).await;
                    return 2;
                }
                let mut rel_a = wa.files;
                let wb = match collect_recursive(io, &files[1], true).await {
                    Ok(w) => w,
                    Err(e) => {
                        io.write_stderr(format!("diff: {}: {e}\n", files[1]).as_bytes()).await;
                        return 2;
                    }
                };
                if let Some(e) = wb.errors.first() {
                    io.write_stderr(format!("diff: {e}\n").as_bytes()).await;
                    return 2;
                }
                let mut rel_b = wb.files;
                let strip = |root: &str, full: &str| -> String {
                    let prefix = root.trim_end_matches('/');
                    full.strip_prefix(prefix).unwrap_or(full).trim_start_matches('/').to_string()
                };
                rel_a.sort();
                rel_b.sort();
                let mut all_rels: Vec<String> = rel_a.iter().map(|p| strip(&files[0], p))
                    .chain(rel_b.iter().map(|p| strip(&files[1], p)))
                    .collect();
                all_rels.sort();
                all_rels.dedup();
                let mut status = 0u8;
                for rel in all_rels {
                    let pa = format!("{}/{}", files[0].trim_end_matches('/'), rel);
                    let pb = format!("{}/{}", files[1].trim_end_matches('/'), rel);
                    let in_a = rel_a.iter().any(|p| p == &pa || strip(&files[0], p) == rel);
                    let in_b = rel_b.iter().any(|p| p == &pb || strip(&files[1], p) == rel);
                    if in_a && !in_b {
                        if new_file {
                            match io.read_file(&pa).await {
                                Ok(ab) => status |= diff_pair(io, &ab, &[], &pa, &pb, opts).await,
                                Err(e) => {
                                    io.write_stderr(format!("diff: {pa}: {e}\n").as_bytes()).await;
                                    return 2;
                                }
                            }
                        } else {
                            io.write_stdout(format!("Only in {}: {rel}\n", files[0]).as_bytes()).await;
                            status = 1;
                        }
                    } else if !in_a && in_b {
                        if new_file {
                            match io.read_file(&pb).await {
                                Ok(bb) => status |= diff_pair(io, &[], &bb, &pa, &pb, opts).await,
                                Err(e) => {
                                    io.write_stderr(format!("diff: {pb}: {e}\n").as_bytes()).await;
                                    return 2;
                                }
                            }
                        } else {
                            io.write_stdout(format!("Only in {}: {rel}\n", files[1]).as_bytes()).await;
                            status = 1;
                        }
                    } else {
                        let ab = match io.read_file(&pa).await {
                            Ok(v) => v,
                            Err(e) => {
                                io.write_stderr(format!("diff: {pa}: {e}\n").as_bytes()).await;
                                return 2;
                            }
                        };
                        let bb = match io.read_file(&pb).await {
                            Ok(v) => v,
                            Err(e) => {
                                io.write_stderr(format!("diff: {pb}: {e}\n").as_bytes()).await;
                                return 2;
                            }
                        };
                        status |= diff_pair(io, &ab, &bb, &pa, &pb, opts).await;
                    }
                }
                return status;
            }
        }
    }

    let a_bytes = match if files[0] == "-" { io.read_stdin().await } else { io.read_file(&files[0]).await } {
        Ok(b) => b,
        Err(e) => {
            if new_file && files[0] != "-" {
                Vec::new()
            } else {
                io.write_stderr(format!("diff: {}: {e}\n", files[0]).as_bytes()).await;
                return 2;
            }
        }
    };
    let b_bytes = match if files[1] == "-" { io.read_stdin().await } else { io.read_file(&files[1]).await } {
        Ok(b) => b,
        Err(e) => {
            if new_file && files[1] != "-" {
                Vec::new()
            } else {
                io.write_stderr(format!("diff: {}: {e}\n", files[1]).as_bytes()).await;
                return 2;
            }
        }
    };

    diff_pair(io, &a_bytes, &b_bytes, &files[0], &files[1], opts).await
}
