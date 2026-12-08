use crate::dispatch::ExecIo;
use crate::fs_extra::write_file_atomic_opt;
use crate::system::normalize_host_rel;
use crabz2::{compress as bz2_compress, decompress_to_vec as bz2_decompress, Level as Bz2Level};
use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use pronto_cli::proto::{entries, ENTRIES, ERROR, FILE, STAT, UNLINK};
use std::io::{BufReader, Read, Write};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Gzip,
    Bzip2,
    Xz,
}

fn codec_compress(codec: Codec, data: &[u8], level: u32) -> Result<Vec<u8>, String> {
    match codec {
        Codec::Gzip => {
            let mut enc = GzEncoder::new(Vec::new(), Compression::new(level.clamp(1, 9)));
            enc.write_all(data).map_err(|e| format!("{e}"))?;
            enc.finish().map_err(|e| format!("{e}"))
        }
        Codec::Bzip2 => {
            let lv = Bz2Level::new(level.clamp(1, 9) as u8).unwrap_or(Bz2Level::DEFAULT);
            Ok(bz2_compress(data, lv))
        }
        Codec::Xz => {
            let mut out = Vec::new();
            let mut reader = BufReader::new(data);
            lzma_rs::xz_compress(&mut reader, &mut out).map_err(|e| format!("{e}"))?;
            Ok(out)
        }
    }
}

pub(crate) fn codec_decompress(codec: Codec, data: &[u8]) -> Result<Vec<u8>, String> {
    match codec {
        Codec::Gzip => {
            let mut dec = MultiGzDecoder::new(data);
            let mut out = Vec::new();
            dec.read_to_end(&mut out).map_err(|e| format!("{e}"))?;
            Ok(out)
        }
        Codec::Bzip2 => bz2_decompress(data).map_err(|e| format!("{e:?}")),
        Codec::Xz => {
            let mut out = Vec::new();
            let mut reader = BufReader::new(data);
            lzma_rs::xz_decompress(&mut reader, &mut out).map_err(|e| format!("{e}"))?;
            Ok(out)
        }
    }
}

pub async fn run_compress_cmd(
    ctx: &dyn ExecIo,
    args: &[String],
    codec: Codec,
    default_decomp: bool,
    force_stdout: bool,
) -> u8 {
    let who = match (codec, default_decomp, force_stdout) {
        (Codec::Gzip, false, false) => "gzip",
        (Codec::Gzip, true, false) => "gunzip",
        (Codec::Gzip, true, true) => "zcat",
        (Codec::Bzip2, false, false) => "bzip2",
        (Codec::Bzip2, true, false) => "bunzip2",
        (Codec::Xz, false, false) => "xz",
        (Codec::Xz, true, false) => "unxz",
        _ => "compress",
    };
    let mut decomp = default_decomp;
    let mut to_stdout = force_stdout;
    let mut keep = false;
    let mut force = false;
    let mut test_only = false;
    let mut level = 6u32;
    let mut files: Vec<String> = Vec::new();
    let mut opts_done = false;

    for a in args {
        if !opts_done && a == "--" { opts_done = true; continue; }
        if !opts_done && a == "--help" {
            let _ = ctx.write_stdout(prontobox::help::full_help(who).unwrap_or_default().as_bytes()).await;
            return 0;
        }
        if !opts_done && a.starts_with("--") {
            match a.as_str() {
                "--decompress" | "--uncompress" => decomp = true,
                "--stdout" | "--to-stdout" => to_stdout = true,
                "--keep" => keep = true,
                "--test" => test_only = true,
                "--force" => force = true,
                "--verbose" | "--quiet" => {}
                "--fast" => level = 1,
                "--best" => level = 9,
                _ => {
                    let _ = ctx.write_stderr(prontobox::help::invalid_opt(who, a).as_bytes()).await;
                    return 1;
                }
            }
        } else if !opts_done && a.starts_with('-') && a.len() > 1 {
            for b in a[1..].bytes() {
                match b {
                    b'd' => decomp = true,
                    b'c' => to_stdout = true,
                    b'k' => keep = true,
                    b't' => test_only = true,
                    b'f' => force = true,
                    b'v' | b'q' => {}
                    b'1'..=b'9' => level = (b - b'0') as u32,
                    _ => {
                        let _ = ctx.write_stderr(prontobox::help::invalid_short(who, char::from(b)).as_bytes()).await;
                        return 1;
                    }
                }
            }
        } else {
            files.push(a.clone());
        }
    }

    if files.is_empty() {
        let raw = match ctx.read_stdin_all().await {
            Ok(b) => b,
            Err(e) => { let _ = ctx.write_stderr(format!("{who}: {e}\n").as_bytes()).await; return 1; }
        };
        let res = if decomp || test_only { codec_decompress(codec, &raw) } else { codec_compress(codec, &raw, level) };
        return match res {
            Ok(out) => {
                if !test_only { let _ = ctx.write_stdout(&out).await; }
                0
            }
            Err(e) => { let _ = ctx.write_stderr(format!("{who}: {e}\n").as_bytes()).await; 1 }
        };
    }

    let ext = match codec { Codec::Gzip => ".gz", Codec::Bzip2 => ".bz2", Codec::Xz => ".xz" };
    let mut mutated = false;
    for f in files {
        if f == "-" {
            let raw = match ctx.read_stdin_all().await {
                Ok(b) => b,
                Err(e) => { let _ = ctx.write_stderr(format!("{who}: {e}\n").as_bytes()).await; return 1; }
            };
            let res = if decomp || test_only { codec_decompress(codec, &raw) } else { codec_compress(codec, &raw, level) };
            match res {
                Ok(out) => {
                    if !test_only { let _ = ctx.write_stdout(&out).await; }
                }
                Err(e) => { let _ = ctx.write_stderr(format!("{who}: {e}\n").as_bytes()).await; return 1; }
            }
            continue;
        }
        let hsrc = normalize_host_rel(&ctx.cwd(), &f);
        let src_meta = if !to_stdout && !test_only {
            let (sop, sdata) = ctx.bridge().call(STAT, hsrc.clone().into_bytes()).await;
            if sop != ENTRIES {
                let _ = ctx.write_stderr(format!("{who}: {f}: {}\n", String::from_utf8_lossy(&sdata)).as_bytes()).await;
                return 1;
            }
            Some(entries(&sdata).into_iter().next().unwrap())
        } else {
            None
        };

        let dst = if to_stdout || test_only {
            String::new()
        } else if decomp {
            if let Some(stripped) = f.strip_suffix(ext) {
                stripped.to_string()
            } else if codec == Codec::Gzip && f.ends_with(".tgz") {
                format!("{}.tar", &f[..f.len() - 4])
            } else {
                let _ = ctx.write_stderr(format!("{who}: {f}: unknown suffix -- ignored\n").as_bytes()).await;
                return 1;
            }
        } else {
            if !force && (f.ends_with(ext) || (codec == Codec::Gzip && f.ends_with(".tgz"))) {
                let _ = ctx.write_stderr(format!("{who}: {f}: already has {ext} suffix -- unchanged\n").as_bytes()).await;
                return 1;
            }
            format!("{f}{ext}")
        };

        let raw = match ctx.read_file(&f).await {
            Ok(b) => b,
            Err(e) => { let _ = ctx.write_stderr(format!("{who}: {f}: {e}\n").as_bytes()).await; return 1; }
        };
        let res = if decomp || test_only { codec_decompress(codec, &raw) } else { codec_compress(codec, &raw, level) };
        let out = match res {
            Ok(v) => v,
            Err(e) => { let _ = ctx.write_stderr(format!("{who}: {f}: {e}\n").as_bytes()).await; return 1; }
        };
        if test_only { continue; }
        if to_stdout {
            let _ = ctx.write_stdout(&out).await;
            continue;
        }
        let src_ent = src_meta.unwrap();
        let src_mode = {
            let m = src_ent.mode & 0o777;
            if m == 0 { 0o644 } else { m }
        };
        let hdst = normalize_host_rel(&ctx.cwd(), &dst);
        if let Err(e) = write_file_atomic_opt(ctx, &hdst, src_mode, &out, !force).await {
            let _ = ctx.write_stderr(format!("{who}: {dst}: {e}\n").as_bytes()).await;
            return 1;
        }
        mutated = true;
        if !keep {
            let mut ureq = Vec::with_capacity(17 + hsrc.len());
            ureq.push(FILE);
            ureq.extend_from_slice(&src_ent.size.to_le_bytes());
            ureq.extend_from_slice(&src_ent.mtime.to_le_bytes());
            ureq.extend_from_slice(hsrc.as_bytes());
            let (uop, udata) = ctx.bridge().call(UNLINK, ureq).await;
            if uop == ERROR || udata.first().copied().unwrap_or(0) != 0 {
                let msg = String::from_utf8_lossy(&udata[1.min(udata.len())..]);
                let _ = ctx.write_stderr(format!("{who}: {f}: {msg}\n").as_bytes()).await;
                return 1;
            }
        }
    }
    if mutated { ctx.on_mutated().await; }
    0
}
