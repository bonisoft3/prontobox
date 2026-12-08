use crate::guest_io::{collect_recursive, GuestIo};
use prontobox::help;
use regex::bytes::{Regex, RegexBuilder};

pub async fn run_grep<I: GuestIo>(io: &I, args: &[String]) -> u8 {
    let mut fixed = false;
    let mut ignore_case = false;
    let mut invert = false;
    let mut line_number = false;
    let mut count_only = false;
    let mut files_with_matches = false;
    let mut files_without_match = false;
    let mut quiet = false;
    let mut only_matching = false;
    let mut word_regexp = false;
    let mut line_regexp = false;
    let mut no_messages = false;
    let mut recursive = false;
    let mut deref_rec = false;
    let mut max_count: Option<u64> = None;
    let mut after_ctx: usize = 0;
    let mut before_ctx: usize = 0;
    let mut force_prefix: Option<bool> = None;
    let mut patterns: Vec<String> = Vec::new();
    let mut pattern_files: Vec<String> = Vec::new();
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
            if let Some(txt) = help::full_help("grep") {
                io.write_stdout(txt.as_bytes()).await;
            }
            return 0;
        }
        if !literal && a.starts_with("--") {
            if a == "--extended-regexp" || a == "--basic-regexp" {
                fixed = false;
            } else if a == "--fixed-strings" {
                fixed = true;
            } else if a == "--ignore-case" {
                ignore_case = true;
            } else if a == "--invert-match" {
                invert = true;
            } else if a == "--line-number" {
                line_number = true;
            } else if a == "--count" {
                count_only = true;
            } else if a == "--files-with-matches" {
                files_with_matches = true;
                files_without_match = false;
            } else if a == "--files-without-match" {
                files_without_match = true;
                files_with_matches = false;
            } else if a == "--quiet" || a == "--silent" {
                quiet = true;
            } else if a == "--only-matching" {
                only_matching = true;
            } else if a == "--no-filename" {
                force_prefix = Some(false);
            } else if a == "--with-filename" {
                force_prefix = Some(true);
            } else if a == "--word-regexp" {
                word_regexp = true;
            } else if a == "--line-regexp" {
                line_regexp = true;
            } else if a == "--no-messages" {
                no_messages = true;
            } else if a == "--recursive" {
                recursive = true;
            } else if a == "--dereference-recursive" {
                recursive = true;
                deref_rec = true;
            } else if let Some(v) = a.strip_prefix("--max-count=") {
                let Ok(n) = v.parse::<u64>() else {
                    io.write_stderr(help::invalid_arg("grep", "max count", v).as_bytes()).await;
                    return 2;
                };
                max_count = Some(n);
            } else if a == "--max-count" {
                i += 1;
                let Some(v) = args.get(i) else {
                    io.write_stderr(help::missing_arg("grep", "--max-count").as_bytes()).await;
                    return 2;
                };
                let Ok(n) = v.parse::<u64>() else {
                    io.write_stderr(help::invalid_arg("grep", "max count", v).as_bytes()).await;
                    return 2;
                };
                max_count = Some(n);
            } else if let Some(v) = a.strip_prefix("--regexp=") {
                patterns.push(String::from(v));
            } else if a == "--regexp" {
                i += 1;
                let Some(v) = args.get(i) else {
                    io.write_stderr(help::missing_arg("grep", "--regexp").as_bytes()).await;
                    return 2;
                };
                patterns.push(v.clone());
            } else if let Some(v) = a.strip_prefix("--file=") {
                pattern_files.push(String::from(v));
            } else if a == "--file" {
                i += 1;
                let Some(v) = args.get(i) else {
                    io.write_stderr(help::missing_arg("grep", "--file").as_bytes()).await;
                    return 2;
                };
                pattern_files.push(v.clone());
            } else if let Some(v) = a.strip_prefix("--after-context=") {
                let Ok(n) = v.parse::<usize>() else {
                    io.write_stderr(help::invalid_arg("grep", "context", v).as_bytes()).await;
                    return 2;
                };
                after_ctx = n;
            } else if let Some(v) = a.strip_prefix("--before-context=") {
                let Ok(n) = v.parse::<usize>() else {
                    io.write_stderr(help::invalid_arg("grep", "context", v).as_bytes()).await;
                    return 2;
                };
                before_ctx = n;
            } else if let Some(v) = a.strip_prefix("--context=") {
                let Ok(n) = v.parse::<usize>() else {
                    io.write_stderr(help::invalid_arg("grep", "context", v).as_bytes()).await;
                    return 2;
                };
                before_ctx = n;
                after_ctx = n;
            } else {
                io.write_stderr(help::invalid_opt("grep", a).as_bytes()).await;
                return 2;
            }
            i += 1;
            continue;
        }
        if !literal && a.starts_with('-') && a.len() > 1 {
            let mut chars = a[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    'E' | 'G' => fixed = false,
                    'F' => fixed = true,
                    'i' => ignore_case = true,
                    'v' => invert = true,
                    'n' => line_number = true,
                    'c' => count_only = true,
                    'l' => { files_with_matches = true; files_without_match = false; }
                    'L' => { files_without_match = true; files_with_matches = false; }
                    'q' => quiet = true,
                    'o' => only_matching = true,
                    'h' => force_prefix = Some(false),
                    'H' => force_prefix = Some(true),
                    'w' => word_regexp = true,
                    'x' => line_regexp = true,
                    's' => no_messages = true,
                    'r' => recursive = true,
                    'R' => { recursive = true; deref_rec = true; }
                    'e' => {
                        let rest: String = chars.collect();
                        if rest.is_empty() {
                            i += 1;
                            let Some(p) = args.get(i) else {
                                io.write_stderr(help::missing_arg("grep", "-e").as_bytes()).await;
                                return 2;
                            };
                            patterns.push(p.clone());
                        } else {
                            patterns.push(rest);
                        }
                        break;
                    }
                    'f' => {
                        let rest: String = chars.collect();
                        if rest.is_empty() {
                            i += 1;
                            let Some(p) = args.get(i) else {
                                io.write_stderr(help::missing_arg("grep", "-f").as_bytes()).await;
                                return 2;
                            };
                            pattern_files.push(p.clone());
                        } else {
                            pattern_files.push(rest);
                        }
                        break;
                    }
                    'm' => {
                        let rest: String = chars.collect();
                        let val = if rest.is_empty() {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                io.write_stderr(help::missing_arg("grep", "-m").as_bytes()).await;
                                return 2;
                            };
                            v.clone()
                        } else {
                            rest
                        };
                        let Ok(n) = val.parse::<u64>() else {
                            io.write_stderr(help::invalid_arg("grep", "max count", &val).as_bytes()).await;
                            return 2;
                        };
                        max_count = Some(n);
                        break;
                    }
                    'A' | 'B' | 'C' => {
                        let rest: String = chars.collect();
                        let val = if rest.is_empty() {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                let opt = match c { 'A' => "-A", 'B' => "-B", _ => "-C" };
                                io.write_stderr(help::missing_arg("grep", opt).as_bytes()).await;
                                return 2;
                            };
                            v.clone()
                        } else {
                            rest
                        };
                        let Ok(n) = val.parse::<usize>() else {
                            io.write_stderr(help::invalid_arg("grep", "context", &val).as_bytes()).await;
                            return 2;
                        };
                        match c {
                            'A' => after_ctx = n,
                            'B' => before_ctx = n,
                            _ => { before_ctx = n; after_ctx = n; }
                        }
                        break;
                    }
                    _ => {
                        io.write_stderr(help::invalid_short("grep", c).as_bytes()).await;
                        return 2;
                    }
                }
            }
        } else if patterns.is_empty() && pattern_files.is_empty() && files.is_empty() {
            patterns.push(a.clone());
        } else {
            files.push(a.clone());
        }
        i += 1;
    }

    for pf in &pattern_files {
        let bytes = match if pf == "-" { io.read_stdin().await } else { io.read_file(pf).await } {
            Ok(b) => b,
            Err(e) => {
                io.write_stderr(format!("grep: {pf}: {e}\n").as_bytes()).await;
                return 2;
            }
        };
        let text = String::from_utf8_lossy(&bytes);
        for line in text.lines() {
            patterns.push(String::from(line));
        }
    }

    if patterns.is_empty() && pattern_files.is_empty() {
        io.write_stderr(help::missing_operand("grep").as_bytes()).await;
        return 2;
    }
    if files.is_empty() {
        files.push(String::from(if recursive { "." } else { "-" }));
    }

    let re: Option<Regex> = if patterns.is_empty() {
        None
    } else {
        let core_pat = if patterns.len() == 1 {
            let p = &patterns[0];
            if fixed { regex::escape(p) } else { p.clone() }
        } else {
            patterns
                .iter()
                .map(|p| if fixed { regex::escape(p) } else { format!("(?:{p})") })
                .collect::<Vec<_>>()
                .join("|")
        };
        let mut final_pat = core_pat;
        if word_regexp {
            final_pat = format!(r"\b(?:{final_pat})\b");
        }
        if line_regexp {
            final_pat = format!("^(?:{final_pat})$");
        }
        match RegexBuilder::new(&final_pat).case_insensitive(ignore_case).build() {
            Ok(r) => Some(r),
            Err(e) => {
                io.write_stderr(format!("grep: {e}\n").as_bytes()).await;
                return 2;
            }
        }
    };

    let mut had_error = false;
    let expanded_files = if recursive {
        let mut expanded = Vec::new();
        for f in &files {
            if f == "-" {
                expanded.push(f.clone());
            } else {
                match collect_recursive(io, f, deref_rec).await {
                    Ok(mut walk) => {
                        for e in walk.errors {
                            if !no_messages {
                                io.write_stderr(format!("grep: {e}\n").as_bytes()).await;
                            }
                            had_error = true;
                        }
                        expanded.append(&mut walk.files);
                    }
                    Err(e) => {
                        if !no_messages {
                            io.write_stderr(format!("grep: {f}: {e}\n").as_bytes()).await;
                        }
                        had_error = true;
                    }
                }
            }
        }
        expanded
    } else {
        files
    };

    let show_prefix = force_prefix.unwrap_or(expanded_files.len() > 1 || recursive);
    let mut any_match = false;
    let mut stdin_cached: Option<Vec<u8>> = None;

    for path in &expanded_files {
        let content = if path == "-" {
            match &stdin_cached {
                Some(b) => b.clone(),
                None => match io.read_stdin().await {
                    Ok(b) => {
                        stdin_cached = Some(b.clone());
                        b
                    }
                    Err(e) => {
                        if !no_messages {
                            io.write_stderr(format!("grep: (standard input): {e}\n").as_bytes()).await;
                        }
                        had_error = true;
                        continue;
                    }
                },
            }
        } else {
            match io.read_file(path).await {
                Ok(b) => b,
                Err(e) => {
                    if !no_messages {
                        io.write_stderr(format!("grep: {path}: {e}\n").as_bytes()).await;
                    }
                    had_error = true;
                    continue;
                }
            }
        };

        let label = if path == "-" { "(standard input)" } else { path.as_str() };
        let lines: Vec<&[u8]> = content
            .split_inclusive(|&b| b == b'\n')
            .map(|raw| raw.strip_suffix(b"\n").unwrap_or(raw))
            .collect();
        let mut match_flags = vec![false; lines.len()];
        let mut count: u64 = 0;
        for (idx, line) in lines.iter().enumerate() {
            if max_count.map(|m| count >= m).unwrap_or(false) {
                break;
            }
            if re.as_ref().map_or(false, |rx| rx.is_match(line)) ^ invert {
                match_flags[idx] = true;
                count += 1;
            }
        }
        let file_matched = count > 0;
        if file_matched {
            any_match = true;
            if quiet {
                return 0;
            }
        }
        if files_with_matches {
            if file_matched {
                io.write_stdout(format!("{label}\n").as_bytes()).await;
            }
            continue;
        }
        if files_without_match {
            if !file_matched {
                any_match = true;
                io.write_stdout(format!("{label}\n").as_bytes()).await;
            }
            continue;
        }
        let mut out = Vec::new();
        if count_only {
            if !quiet {
                if show_prefix {
                    out.extend_from_slice(label.as_bytes());
                    out.push(b':');
                }
                out.extend_from_slice(format!("{count}\n").as_bytes());
                io.write_stdout(&out).await;
            }
            continue;
        }
        if (before_ctx > 0 || after_ctx > 0) && !only_matching {
            let mut print_flags = vec![false; lines.len()];
            for (idx, &is_m) in match_flags.iter().enumerate() {
                if is_m {
                    let lo = idx.saturating_sub(before_ctx);
                    let hi = (idx + after_ctx).min(lines.len().saturating_sub(1));
                    for slot in &mut print_flags[lo..=hi] {
                        *slot = true;
                    }
                }
            }
            let mut prev_printed: Option<usize> = None;
            for (idx, &show) in print_flags.iter().enumerate() {
                if !show {
                    continue;
                }
                if let Some(prev) = prev_printed {
                    if idx > prev + 1 {
                        out.extend_from_slice(b"--\n");
                    }
                }
                prev_printed = Some(idx);
                let sep = if match_flags[idx] { b':' } else { b'-' };
                if show_prefix {
                    out.extend_from_slice(label.as_bytes());
                    out.push(sep);
                }
                if line_number {
                    out.extend_from_slice(format!("{}{}", idx + 1, char::from(sep)).as_bytes());
                }
                out.extend_from_slice(lines[idx]);
                out.push(b'\n');
            }
        } else {
            for (idx, &is_m) in match_flags.iter().enumerate() {
                if !is_m {
                    continue;
                }
                let line = lines[idx];
                if only_matching && !invert {
                    if let Some(rx) = &re {
                        for m in rx.find_iter(line) {
                            if m.is_empty() {
                                continue;
                            }
                            if show_prefix {
                                out.extend_from_slice(label.as_bytes());
                                out.push(b':');
                            }
                            if line_number {
                                out.extend_from_slice(format!("{}:", idx + 1).as_bytes());
                            }
                            out.extend_from_slice(m.as_bytes());
                            out.push(b'\n');
                        }
                    }
                } else {
                    if show_prefix {
                        out.extend_from_slice(label.as_bytes());
                        out.push(b':');
                    }
                    if line_number {
                        out.extend_from_slice(format!("{}:", idx + 1).as_bytes());
                    }
                    out.extend_from_slice(line);
                    out.push(b'\n');
                }
            }
        }
        if !out.is_empty() {
            io.write_stdout(&out).await;
        }
    }

    if had_error { 2 } else if any_match { 0 } else { 1 }
}
