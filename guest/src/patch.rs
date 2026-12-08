use crate::dispatch::ExecIo;
use crate::fs_extra::write_file_atomic;
use crate::system::normalize_host_rel;

struct Hunk {
    old_start: usize,
    old_count: usize,
    lines: Vec<(char, String)>,
}

struct FilePatch {
    old_path: String,
    new_path: String,
    hunks: Vec<Hunk>,
}

fn strip_prefix(p: &str, strip: Option<usize>) -> String {
    let clean = p.split('\t').next().unwrap_or(p).trim();
    match strip {
        None => clean.rsplit('/').next().unwrap_or(clean).to_string(),
        Some(0) => clean.to_string(),
        Some(n) => {
            let mut comps: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();
            if n < comps.len() { comps.drain(..n); comps.join("/") } else { clean.rsplit('/').next().unwrap_or(clean).to_string() }
        }
    }
}

fn parse_hunk_hdr(line: &str) -> Option<(usize, usize, usize, usize)> {
    // @@ -old_start[,old_count] +new_start[,new_count] @@
    let body = line.strip_prefix("@@ ")?;
    let end = body.find(" @@")?;
    let spec = &body[..end];
    let (old_s, new_s) = spec.split_once(' ')?;
    let parse_span = |s: &str| -> Option<(usize, usize)> {
        if let Some((a, b)) = s.split_once(',') { Some((a.parse().ok()?, b.parse().ok()?)) }
        else { Some((s.parse().ok()?, 1)) }
    };
    let (os, oc) = parse_span(old_s.strip_prefix('-')?)?;
    let (ns, nc) = parse_span(new_s.strip_prefix('+')?)?;
    Some((os, oc, ns, nc))
}

fn parse_unified_diff(text: &str) -> Vec<FilePatch> {
    let lines: Vec<&str> = text.lines().collect();
    let mut patches = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].starts_with("--- ") && i + 1 < lines.len() && lines[i + 1].starts_with("+++ ") {
            let old_path = lines[i][4..].split('\t').next().unwrap_or("").trim().to_string();
            let new_path = lines[i + 1][4..].split('\t').next().unwrap_or("").trim().to_string();
            i += 2;
            let mut hunks = Vec::new();
            while i < lines.len() && !lines[i].starts_with("--- ") {
                if let Some((os, oc, _ns, _nc)) = parse_hunk_hdr(lines[i]) {
                    i += 1;
                    let mut hlines = Vec::new();
                    while i < lines.len() && !lines[i].starts_with("@@ ") && !lines[i].starts_with("--- ") {
                        let l = lines[i];
                        if let Some(first) = l.chars().next() {
                            if matches!(first, ' ' | '-' | '+') {
                                hlines.push((first, String::from(&l[1..])));
                            } else if first == '\\' {
                                // "\ No newline at end of file"
                            } else {
                                break;
                            }
                        } else {
                            hlines.push((' ', String::new()));
                        }
                        i += 1;
                    }
                    hunks.push(Hunk { old_start: os, old_count: oc, lines: hlines });
                } else {
                    i += 1;
                }
            }
            patches.push(FilePatch { old_path, new_path, hunks });
        } else {
            i += 1;
        }
    }
    patches
}

fn apply_hunks(orig: &str, hunks: &[Hunk], reverse: bool, forward: bool) -> Result<String, String> {
    let had_trailing_nl = orig.ends_with('\n');
    let mut src: Vec<String> = orig.lines().map(String::from).collect();
    let mut out: Vec<String> = Vec::new();
    let mut cur = 0usize;

    for (hi, h) in hunks.iter().enumerate() {
        let expect_op = if reverse { '+' } else { '-' };
        let insert_op = if reverse { '-' } else { '+' };
        let target_start = if h.old_start == 0 { 0 } else { h.old_start - 1 };
        let expected: Vec<&str> = h.lines.iter().filter(|(op, _)| *op == ' ' || *op == expect_op).map(|(_, s)| s.as_str()).collect();
        let replacement: Vec<&str> = h.lines.iter().filter(|(op, _)| *op == ' ' || *op == insert_op).map(|(_, s)| s.as_str()).collect();

        // Try exact position first, then small fuzz offset search
        let find_slice = |needle: &[&str]| -> Option<usize> {
            if target_start + needle.len() <= src.len()
                && src[target_start..target_start + needle.len()].iter().map(String::as_str).eq(needle.iter().copied())
            {
                Some(target_start)
            } else {
                (cur..=src.len().saturating_sub(needle.len())).find(|&p| {
                    src[p..p + needle.len()].iter().map(String::as_str).eq(needle.iter().copied())
                })
            }
        };

        let found_pos = find_slice(&expected);
        if found_pos.is_none() && forward && !reverse {
            if let Some(pos) = find_slice(&replacement) {
                if pos >= cur {
                    out.extend(src[cur..pos].iter().cloned());
                    out.extend(replacement.into_iter().map(String::from));
                    cur = pos + src[pos..].len().min(h.lines.iter().filter(|(op, _)| *op == ' ' || *op == insert_op).count());
                    continue;
                }
            }
        }
        let Some(pos) = found_pos else {
            return Err(format!("Hunk #{} FAILED (expected {} lines)", hi + 1, expected.len().max(h.old_count * 0)));
        };
        if pos < cur {
            return Err(format!("Hunk #{} overlaps", hi + 1));
        }
        out.extend(src[cur..pos].iter().cloned());
        out.extend(replacement.into_iter().map(String::from));
        cur = pos + expected.len();
    }
    out.extend(src.drain(cur..));
    let mut res = out.join("\n");
    if had_trailing_nl && !res.is_empty() {
        res.push('\n');
    }
    Ok(res)
}

pub async fn run_patch(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut strip: Option<usize> = None;
    let mut reverse = false;
    let mut forward = false;
    let mut patch_file: Option<String> = None;
    let mut out_file: Option<String> = None;
    let mut chdir: Option<String> = None;
    let mut silent = false;
    let mut dry_run = false;
    let mut positional: Vec<String> = Vec::new();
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
            let _ = ctx.write_stdout(prontobox::help::full_help("patch").unwrap_or_default().as_bytes()).await;
            return 0;
        }
        if !opts_done && a.starts_with("--") {
            if a == "--reverse" { reverse = true; }
            else if a == "--forward" { forward = true; }
            else if a == "--silent" || a == "--quiet" { silent = true; }
            else if a == "--dry-run" { dry_run = true; }
            else if a == "--strip" {
                i += 1;
                let Some(s) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("patch", "--strip").as_bytes()).await;
                    return 2;
                };
                strip = s.parse().ok();
                if strip.is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("patch", "strip count", s).as_bytes()).await;
                    return 2;
                }
            } else if let Some(s) = a.strip_prefix("--strip=") {
                strip = s.parse().ok();
                if strip.is_none() {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("patch", "strip count", s).as_bytes()).await;
                    return 2;
                }
            } else if a == "--input" {
                i += 1;
                let Some(f) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("patch", "--input").as_bytes()).await;
                    return 2;
                };
                patch_file = Some(f.clone());
            } else if let Some(f) = a.strip_prefix("--input=") {
                patch_file = Some(String::from(f));
            } else if a == "--output" {
                i += 1;
                let Some(f) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("patch", "--output").as_bytes()).await;
                    return 2;
                };
                out_file = Some(f.clone());
            } else if let Some(f) = a.strip_prefix("--output=") {
                out_file = Some(String::from(f));
            } else if a == "--directory" {
                i += 1;
                let Some(d) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("patch", "--directory").as_bytes()).await;
                    return 2;
                };
                chdir = Some(d.clone());
            } else if let Some(d) = a.strip_prefix("--directory=") {
                chdir = Some(String::from(d));
            } else {
                let _ = ctx.write_stderr(prontobox::help::invalid_opt("patch", a).as_bytes()).await;
                return 2;
            }
        } else if !opts_done && a.starts_with('-') && a.len() > 1 {
            let mut chars = a[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    'R' => reverse = true,
                    'N' => forward = true,
                    's' => silent = true,
                    'p' | 'i' | 'o' | 'd' => {
                        let rest: String = chars.collect();
                        let opt = format!("-{c}");
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                let _ = ctx.write_stderr(prontobox::help::missing_arg("patch", &opt).as_bytes()).await;
                                return 2;
                            };
                            v.clone()
                        };
                        match c {
                            'p' => {
                                strip = val.parse().ok();
                                if strip.is_none() {
                                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("patch", "strip count", &val).as_bytes()).await;
                                    return 2;
                                }
                            }
                            'i' => patch_file = Some(val),
                            'o' => out_file = Some(val),
                            _ => chdir = Some(val),
                        }
                        break;
                    }
                    _ => {
                        let _ = ctx.write_stderr(prontobox::help::invalid_short("patch", c).as_bytes()).await;
                        return 2;
                    }
                }
            }
        } else {
            positional.push(a.clone());
        }
        i += 1;
    }

    if patch_file.is_none() && positional.len() >= 2 {
        patch_file = Some(positional.remove(1));
    }
    let resolve_path = |p: &str| -> String {
        match chdir.as_deref() {
            Some(d) if !p.starts_with('/') => format!("{d}/{p}"),
            _ => String::from(p),
        }
    };

    let patch_bytes = if let Some(ref pf) = patch_file {
        match ctx.read_file(pf).await {
            Ok(b) => b,
            Err(e) => { let _ = ctx.write_stderr(format!("patch: {pf}: {e}\n").as_bytes()).await; return 2; }
        }
    } else {
        match ctx.read_stdin_all().await {
            Ok(b) => b,
            Err(e) => { let _ = ctx.write_stderr(format!("patch: stdin: {e}\n").as_bytes()).await; return 2; }
        }
    };

    let patches = parse_unified_diff(&String::from_utf8_lossy(&patch_bytes));
    if patches.is_empty() {
        let _ = ctx.write_stderr(b"patch: no valid unified diff found\n").await;
        return 2;
    }

    for (idx, fp) in patches.iter().enumerate() {
        let raw_name = if idx == 0 && !positional.is_empty() {
            positional[0].clone()
        } else if fp.new_path != "/dev/null" {
            strip_prefix(&fp.new_path, strip)
        } else {
            strip_prefix(&fp.old_path, strip)
        };
        let target_name = resolve_path(&raw_name);
        let orig = ctx.read_file(&target_name).await.map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        match apply_hunks(&orig, &fp.hunks, reverse, forward) {
            Ok(updated) => {
                if !silent {
                    let _ = ctx.write_stdout(format!("patching file {target_name}\n").as_bytes()).await;
                }
                if !dry_run {
                    let dest = if idx == 0 {
                        out_file.as_deref().map(&resolve_path).unwrap_or(target_name.clone())
                    } else {
                        target_name.clone()
                    };
                    let hd = normalize_host_rel(&ctx.cwd(), &dest);
                    if let Err(e) = write_file_atomic(ctx, &hd, 0o644, updated.as_bytes()).await {
                        let _ = ctx.write_stderr(format!("patch: {dest}: {e}\n").as_bytes()).await;
                        return 2;
                    }
                    ctx.on_mutated().await;
                }
            }
            Err(e) => {
                let _ = ctx.write_stderr(format!("patch: {target_name}: {e}\n").as_bytes()).await;
                return 1;
            }
        }
    }
    0
}
