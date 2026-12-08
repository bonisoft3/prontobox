use crate::bridge::HostBridge;
use crate::dispatch::{run_command, ExecIo};
use pronto_cli::proto::{decode_clock, CLOCK, YIELD};
use prontobox::help;
use prontobox::sleep::parse_duration_ms;
use prontobox::timeout_rules::valid_signal_spec;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use yash_executor::Executor;

pub async fn run_time(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut posix = false;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            i += 1;
            break;
        }
        if a == "--help" {
            if let Some(txt) = help::full_help("time") {
                let _ = ctx.write_stdout(txt.as_bytes()).await;
            }
            return 0;
        }
        if a.starts_with("--") {
            match a.as_str() {
                "--portability" => posix = true,
                "--verbose" => {}
                _ => {
                    let _ = ctx.write_stderr(help::invalid_opt("time", a).as_bytes()).await;
                    return 2;
                }
            }
            i += 1;
        } else if a.starts_with('-') && a.len() > 1 {
            for ch in a[1..].chars() {
                match ch {
                    'p' => posix = true,
                    'v' => {}
                    _ => {
                        let _ = ctx.write_stderr(help::invalid_short("time", ch).as_bytes()).await;
                        return 2;
                    }
                }
            }
            i += 1;
        } else {
            break;
        }
    }
    let Some(cmd) = args.get(i) else {
        let _ = ctx.write_stderr(help::missing_operand("time").as_bytes()).await;
        return 1;
    };
    let (_, c0) = ctx.bridge().call(CLOCK, Vec::new()).await;
    let t0 = decode_clock(&c0).map(|(_, mono, _)| mono).unwrap_or(0);
    let code = run_command(ctx, cmd, args[i + 1..].to_vec()).await;
    let (_, c1) = ctx.bridge().call(CLOCK, Vec::new()).await;
    let t1 = decode_clock(&c1).map(|(_, mono, _)| mono).unwrap_or(t0);
    let elapsed_ns = t1.saturating_sub(t0);
    let secs = elapsed_ns / 1_000_000_000;
    let rem_ms = (elapsed_ns % 1_000_000_000) / 1_000_000;
    let msg = if posix {
        let centis = rem_ms / 10;
        format!("real {secs}.{centis:02}\nuser 0.00\nsys 0.00\n")
    } else {
        let mins = secs / 60;
        let rem_s = secs % 60;
        format!("\nreal\t{mins}m{rem_s}.{rem_ms:03}s\nuser\t0m0.000s\nsys\t0m0.000s\n")
    };
    let _ = ctx.write_stderr(msg.as_bytes()).await;
    code
}

pub async fn run_timeout(ctx: &dyn ExecIo, args: &[String], nested: bool) -> u8 {
    let mut i = 0;
    let mut preserve_status = false;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            i += 1;
            break;
        }
        if a == "--help" {
            if let Some(txt) = help::full_help("timeout") {
                let _ = ctx.write_stdout(txt.as_bytes()).await;
            }
            return 0;
        }
        if a.starts_with("--") {
            if a == "--preserve-status" {
                preserve_status = true;
            } else if a == "--verbose" || a == "--foreground" {
            } else if let Some(sig) = a.strip_prefix("--signal=") {
                if !valid_signal_spec(sig) {
                    let _ = ctx.write_stderr(help::invalid_arg("timeout", "signal", sig).as_bytes()).await;
                    return 125;
                }
            } else if a == "--signal" {
                i += 1;
                let Some(sig) = args.get(i) else {
                    let _ = ctx.write_stderr(help::missing_arg("timeout", "--signal").as_bytes()).await;
                    return 125;
                };
                if !valid_signal_spec(sig) {
                    let _ = ctx.write_stderr(help::invalid_arg("timeout", "signal", sig).as_bytes()).await;
                    return 125;
                }
            } else if let Some(kd) = a.strip_prefix("--kill-after=") {
                if parse_duration_ms(kd).is_none() {
                    let _ = ctx.write_stderr(help::invalid_arg("timeout", "time interval", kd).as_bytes()).await;
                    return 125;
                }
            } else if a == "--kill-after" {
                i += 1;
                let Some(kd) = args.get(i) else {
                    let _ = ctx.write_stderr(help::missing_arg("timeout", "--kill-after").as_bytes()).await;
                    return 125;
                };
                if parse_duration_ms(kd).is_none() {
                    let _ = ctx.write_stderr(help::invalid_arg("timeout", "time interval", kd).as_bytes()).await;
                    return 125;
                }
            } else {
                let _ = ctx.write_stderr(help::invalid_opt("timeout", a).as_bytes()).await;
                return 125;
            }
            i += 1;
            continue;
        }
        if a.starts_with('-') && a.len() > 1 {
            let mut chars = a[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    'v' => {}
                    's' => {
                        let rest: String = chars.collect();
                        let sig = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                let _ = ctx.write_stderr(help::missing_arg("timeout", "-s").as_bytes()).await;
                                return 125;
                            };
                            v.clone()
                        };
                        if !valid_signal_spec(&sig) {
                            let _ = ctx.write_stderr(help::invalid_arg("timeout", "signal", &sig).as_bytes()).await;
                            return 125;
                        }
                        break;
                    }
                    'k' => {
                        let rest: String = chars.collect();
                        let kd = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                let _ = ctx.write_stderr(help::missing_arg("timeout", "-k").as_bytes()).await;
                                return 125;
                            };
                            v.clone()
                        };
                        if parse_duration_ms(&kd).is_none() {
                            let _ = ctx.write_stderr(help::invalid_arg("timeout", "time interval", &kd).as_bytes()).await;
                            return 125;
                        }
                        break;
                    }
                    _ => {
                        let _ = ctx.write_stderr(help::invalid_short("timeout", c).as_bytes()).await;
                        return 125;
                    }
                }
            }
            i += 1;
            continue;
        }
        break;
    }
    let Some(dur_s) = args.get(i) else {
        let _ = ctx.write_stderr(help::missing_operand("timeout").as_bytes()).await;
        return 125;
    };
    let Some(cmd) = args.get(i + 1) else {
        let _ = ctx.write_stderr(help::try_help("timeout", "missing command").as_bytes()).await;
        return 125;
    };
    let Some(dur_ms) = parse_duration_ms(dur_s) else {
        let _ = ctx.write_stderr(help::invalid_arg("timeout", "time interval", dur_s).as_bytes()).await;
        return 125;
    };
    if nested && dur_ms > 0 {
        let (_, c0) = ctx.bridge().call(CLOCK, Vec::new()).await;
        let t0 = decode_clock(&c0).map(|(_, m, _)| m).unwrap_or(0);
        let code = run_command(ctx, cmd, args[i + 2..].to_vec()).await;
        let (_, c1) = ctx.bridge().call(CLOCK, Vec::new()).await;
        let t1 = decode_clock(&c1).map(|(_, m, _)| m).unwrap_or(t0);
        if t1.saturating_sub(t0) >= dur_ms.saturating_mul(1_000_000) {
            return if preserve_status { 143 } else { 124 };
        }
        return code;
    }
    run_command(ctx, cmd, args[i + 2..].to_vec()).await
}

fn format_utc_header_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400) as u64;
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    let s = rem % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = y + if mo <= 2 { 1 } else { 0 };
    format!("{yr:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02}")
}

pub async fn run_watch(ctx: &dyn ExecIo, args: &[String], single_shot_if_unbounded: bool) -> u8 {
    let mut interval_s = String::from("2");
    let mut no_title = false;
    let mut errexit = false;
    let mut chgexit = false;
    let mut _differences = false;
    let mut max_count: Option<u64> = if single_shot_if_unbounded { Some(1) } else { None };
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            i += 1;
            break;
        }
        if a == "--help" {
            if let Some(txt) = help::full_help("watch") {
                let _ = ctx.write_stdout(txt.as_bytes()).await;
            }
            return 0;
        }
        if a.starts_with("--") {
            if a == "--no-title" {
                no_title = true;
            } else if a == "--errexit" {
                errexit = true;
            } else if a == "--chgexit" {
                chgexit = true;
            } else if a == "--differences" {
                _differences = true;
            } else if let Some(v) = a.strip_prefix("--interval=") {
                if parse_duration_ms(v).is_none() {
                    let _ = ctx.write_stderr(help::invalid_arg("watch", "interval", v).as_bytes()).await;
                    return 1;
                }
                interval_s = String::from(v);
            } else if a == "--interval" {
                i += 1;
                let Some(v) = args.get(i) else {
                    let _ = ctx.write_stderr(help::missing_arg("watch", "--interval").as_bytes()).await;
                    return 1;
                };
                if parse_duration_ms(v).is_none() {
                    let _ = ctx.write_stderr(help::invalid_arg("watch", "interval", v).as_bytes()).await;
                    return 1;
                }
                interval_s = v.clone();
            } else if let Some(v) = a.strip_prefix("--count=") {
                match v.parse::<u64>() {
                    Ok(n) if n > 0 => max_count = Some(n),
                    _ => {
                        let _ = ctx.write_stderr(help::invalid_arg("watch", "count", v).as_bytes()).await;
                        return 1;
                    }
                }
            } else if a == "--count" {
                i += 1;
                let Some(v) = args.get(i) else {
                    let _ = ctx.write_stderr(help::missing_arg("watch", "--count").as_bytes()).await;
                    return 1;
                };
                match v.parse::<u64>() {
                    Ok(n) if n > 0 => max_count = Some(n),
                    _ => {
                        let _ = ctx.write_stderr(help::invalid_arg("watch", "count", v).as_bytes()).await;
                        return 1;
                    }
                }
            } else {
                let _ = ctx.write_stderr(help::invalid_opt("watch", a).as_bytes()).await;
                return 1;
            }
            i += 1;
            continue;
        }
        if a.starts_with('-') && a.len() > 1 {
            let mut chars = a[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    't' => no_title = true,
                    'e' => errexit = true,
                    'g' => chgexit = true,
                    'd' => _differences = true,
                    'n' => {
                        let rest: String = chars.collect();
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                let _ = ctx.write_stderr(help::missing_arg("watch", "-n").as_bytes()).await;
                                return 1;
                            };
                            v.clone()
                        };
                        if parse_duration_ms(&val).is_none() {
                            let _ = ctx.write_stderr(help::invalid_arg("watch", "interval", &val).as_bytes()).await;
                            return 1;
                        }
                        interval_s = val;
                        break;
                    }
                    'c' => {
                        let rest: String = chars.collect();
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                let _ = ctx.write_stderr(help::missing_arg("watch", "-c").as_bytes()).await;
                                return 1;
                            };
                            v.clone()
                        };
                        match val.parse::<u64>() {
                            Ok(n) if n > 0 => max_count = Some(n),
                            _ => {
                                let _ = ctx.write_stderr(help::invalid_arg("watch", "count", &val).as_bytes()).await;
                                return 1;
                            }
                        }
                        break;
                    }
                    _ => {
                        let _ = ctx.write_stderr(help::invalid_short("watch", c).as_bytes()).await;
                        return 1;
                    }
                }
            }
            i += 1;
            continue;
        }
        break;
    }
    let Some(cmd) = args.get(i) else {
        let _ = ctx.write_stderr(help::missing_operand("watch").as_bytes()).await;
        return 1;
    };
    let cmd_args = args[i + 1..].to_vec();
    let cmd_display = std::iter::once(cmd.as_str())
        .chain(cmd_args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");

    struct CaptureCtx<'a> {
        inner: &'a dyn ExecIo,
        out: std::cell::RefCell<Vec<u8>>,
        err: std::cell::RefCell<Vec<u8>>,
    }
    impl ExecIo for CaptureCtx<'_> {
        fn cwd(&self) -> String { self.inner.cwd() }
        fn env_overrides(&self) -> Option<&[(String, String)]> { self.inner.env_overrides() }
        fn bridge(&self) -> &Rc<HostBridge> { self.inner.bridge() }
        fn executor(&self) -> Executor<'static> { self.inner.executor() }
        fn read_stdin_chunk(&self, max: usize) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + '_>> {
            self.inner.read_stdin_chunk(max)
        }
        fn read_stdin_all(&self) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + '_>> {
            self.inner.read_stdin_all()
        }
        fn read_file<'a>(&'a self, path: &'a str) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + 'a>> {
            self.inner.read_file(path)
        }
        fn write_stdout<'a>(&'a self, data: &'a [u8]) -> Pin<Box<dyn Future<Output = Result<(), String>> + 'a>> {
            Box::pin(async move {
                self.out.borrow_mut().extend_from_slice(data);
                Ok(())
            })
        }
        fn write_stderr<'a>(&'a self, data: &'a [u8]) -> Pin<Box<dyn Future<Output = Result<(), String>> + 'a>> {
            Box::pin(async move {
                self.err.borrow_mut().extend_from_slice(data);
                Ok(())
            })
        }
        fn on_mutated(&self) -> Pin<Box<dyn Future<Output = ()> + '_>> { self.inner.on_mutated() }
    }

    let mut iter = 0u64;
    let mut prev_out: Option<Vec<u8>> = None;
    let mut current_ms: Option<i64> = None;

    loop {
        if !no_title && current_ms.is_none() {
            let (_, cdata) = ctx.bridge().call(CLOCK, Vec::new()).await;
            if let Some((rt, _, tz)) = decode_clock(&cdata) {
                current_ms = Some((rt.div_euclid(1_000_000)) + (tz as i64) * 1000);
            }
        }
        let cap = CaptureCtx {
            inner: ctx,
            out: std::cell::RefCell::new(Vec::new()),
            err: std::cell::RefCell::new(Vec::new()),
        };
        let code = run_command(&cap, cmd, cmd_args.clone()).await;
        if !no_title {
            let ts = format_utc_header_ms(current_ms.unwrap_or(0));
            let header = format!("Every {interval_s}s: {cmd_display}    {ts}\n\n");
            let _ = ctx.write_stdout(header.as_bytes()).await;
        }
        let out_bytes = cap.out.into_inner();
        let err_bytes = cap.err.into_inner();
        if !err_bytes.is_empty() {
            let _ = ctx.write_stderr(&err_bytes).await;
        }
        if !out_bytes.is_empty() {
            let _ = ctx.write_stdout(&out_bytes).await;
        }
        if errexit && code != 0 {
            return code;
        }
        if chgexit {
            if let Some(prev) = &prev_out {
                if *prev != out_bytes {
                    return 0;
                }
            }
        }
        prev_out = Some(out_bytes);
        iter += 1;
        if max_count.map(|m| iter >= m).unwrap_or(false) {
            return code;
        }
        let (_, tick_data) = ctx.bridge().call(YIELD, b"W".to_vec()).await;
        if tick_data.len() >= 9 {
            current_ms = Some(i64::from_le_bytes(tick_data[1..9].try_into().unwrap_or([0; 8])));
        } else {
            current_ms = None;
        }
    }
}
