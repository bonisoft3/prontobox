use crate::compress::{codec_decompress, Codec};
use crate::dispatch::ExecIo;
use crate::fs_extra::{ensure_dir_parents, write_file_atomic};
use crate::system::{host_parent_dir, normalize_host_rel};
use flate2::read::DeflateDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use pronto_cli::proto::{entries, ENTRIES, ERROR, DIR, LINK, LIST, META_MODE, META_MTIME, MKDIR, SET_META, STAT, STAT_FOLLOW, SYMLINK, SYMLINK_KIND};
use std::collections::BTreeMap;
use std::io::{BufReader, Read, Write};

fn sanitize_archive_path(raw: &str, strip: usize) -> Option<String> {
    if raw.starts_with('/') || raw.starts_with('\\') || (raw.len() >= 2 && raw.as_bytes()[1] == b':') {
        return None;
    }
    let mut comps: Vec<&str> = raw.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    if comps.iter().any(|&s| s == "..") {
        return None;
    }
    if strip > 0 {
        if strip >= comps.len() { return Some(String::new()); }
        comps.drain(..strip);
    }
    if comps.is_empty() { Some(String::from(".")) } else { Some(comps.join("/")) }
}

fn join_base(base_dir: &Option<String>, rel: &str) -> String {
    match base_dir {
        Some(d) if d != "." && !d.is_empty() => {
            if rel == "." { d.clone() } else { format!("{}/{}", d.trim_end_matches('/'), rel) }
        }
        _ => rel.to_string(),
    }
}

// ---------------- TAR (POSIX ustar + PAX `x` long path) ----------------
fn tar_octal(field: &[u8]) -> u64 {
    let mut v = 0u64;
    for &b in field {
        if (b'0'..=b'7').contains(&b) { v = v * 8 + (b - b'0') as u64; }
    }
    v
}

fn put_octal(buf: &mut [u8], val: u64) {
    let s = format!("{:0width$o}", val, width = buf.len() - 1);
    let bytes = s.as_bytes();
    let take = bytes.len().min(buf.len() - 1);
    buf[..take].copy_from_slice(&bytes[bytes.len() - take..]);
    buf[buf.len() - 1] = 0;
}

fn make_tar_header(name: &str, mode: u32, size: u64, mtime: u64, typeflag: u8, linkname: &str) -> [u8; 512] {
    let mut h = [0u8; 512];
    let nb = name.as_bytes();
    let nl = nb.len().min(100);
    h[..nl].copy_from_slice(&nb[..nl]);
    put_octal(&mut h[100..108], (mode & 0o7777) as u64);
    put_octal(&mut h[108..116], 0);
    put_octal(&mut h[116..124], 0);
    put_octal(&mut h[124..136], size);
    put_octal(&mut h[136..148], mtime / 1_000_000_000);
    h[148..156].fill(b' ');
    h[156] = typeflag;
    let lb = linkname.as_bytes();
    let ll = lb.len().min(100);
    h[157..157 + ll].copy_from_slice(&lb[..ll]);
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    let csum: u32 = h.iter().map(|&b| b as u32).sum();
    let cs = format!("{csum:06o}\0 ");
    h[148..156].copy_from_slice(cs.as_bytes());
    h
}

fn append_tar_entry(out: &mut Vec<u8>, name: &str, mode: u32, mtime: u64, typeflag: u8, linkname: &str, data: &[u8]) {
    if name.len() > 100 {
        let line = format!("path={name}\n");
        let rec = format!("{} {line}", line.len() + format!("{} ", line.len() + 2).len());
        let pax = make_tar_header("./PaxHeaders", 0o644, rec.len() as u64, 0, b'x', "");
        out.extend_from_slice(&pax);
        out.extend_from_slice(rec.as_bytes());
        let rem = rec.len() % 512;
        if rem != 0 { out.resize(out.len() + (512 - rem), 0); }
    }
    let hdr = make_tar_header(name, mode, data.len() as u64, mtime, typeflag, linkname);
    out.extend_from_slice(&hdr);
    out.extend_from_slice(data);
    let rem = data.len() % 512;
    if rem != 0 { out.resize(out.len() + (512 - rem), 0); }
}

async fn collect_tar_paths(ctx: &dyn ExecIo, base_dir: &Option<String>, rel: &str, out: &mut Vec<(String, u8, u32, u64)>) -> Result<(), String> {
    let full = join_base(base_dir, rel);
    let hp = normalize_host_rel(&ctx.cwd(), &full);
    let (op, sdata) = ctx.bridge().call(STAT, hp.clone().into_bytes()).await;
    if op != ENTRIES { return Err(format!("{full}: {}", String::from_utf8_lossy(&sdata))); }
    let ent = entries(&sdata).into_iter().next().unwrap();
    out.push((rel.to_string(), ent.kind, ent.mode, ent.mtime));
    if ent.kind == DIR {
        let (lop, ldata) = ctx.bridge().call(LIST, hp.into_bytes()).await;
        if lop == ERROR { return Err(format!("{full}: {}", String::from_utf8_lossy(&ldata))); }
        let mut kids = entries(&ldata);
        kids.sort_by(|a, b| a.name.cmp(&b.name));
        for k in kids {
            let child_rel = if rel == "." { k.name.clone() } else { format!("{}/{}", rel.trim_end_matches('/'), k.name) };
            Box::pin(collect_tar_paths(ctx, base_dir, &child_rel, out)).await?;
        }
    }
    Ok(())
}

pub async fn run_tar(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut create = false;
    let mut extract = false;
    let mut list = false;
    let mut comp: Option<Codec> = None;
    let mut verbose = false;
    let mut preserve = false;
    let mut to_stdout = false;
    let mut file: Option<String> = None;
    let mut chdir: Option<String> = None;
    let mut strip = 0usize;
    let mut members: Vec<String> = Vec::new();
    let mut i = 0;
    let mut opts_done = false;

    while i < args.len() {
        let a = &args[i];
        if !opts_done && a == "--" { opts_done = true; i += 1; continue; }
        if !opts_done && a == "--help" {
            let _ = ctx.write_stdout(prontobox::help::full_help("tar").unwrap_or_default().as_bytes()).await;
            return 0;
        }
        if !opts_done && a.starts_with("--") {
            if a == "--create" { create = true; }
            else if a == "--extract" || a == "--get" { extract = true; }
            else if a == "--list" { list = true; }
            else if a == "--gzip" || a == "--gunzip" { comp = Some(Codec::Gzip); }
            else if a == "--bzip2" { comp = Some(Codec::Bzip2); }
            else if a == "--xz" { comp = Some(Codec::Xz); }
            else if a == "--verbose" { verbose = true; }
            else if a == "--preserve-permissions" || a == "--same-permissions" { preserve = true; }
            else if a == "--to-stdout" { to_stdout = true; }
            else if a == "--strip-components" {
                i += 1;
                let Some(n) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("tar", "--strip-components").as_bytes()).await;
                    return 2;
                };
                strip = match n.parse() {
                    Ok(v) => v,
                    Err(_) => {
                        let _ = ctx.write_stderr(prontobox::help::invalid_arg("tar", "number", n).as_bytes()).await;
                        return 2;
                    }
                };
            } else if let Some(n) = a.strip_prefix("--strip-components=") {
                strip = match n.parse() {
                    Ok(v) => v,
                    Err(_) => {
                        let _ = ctx.write_stderr(prontobox::help::invalid_arg("tar", "number", n).as_bytes()).await;
                        return 2;
                    }
                };
            } else if a == "--directory" {
                i += 1;
                let Some(d) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("tar", "--directory").as_bytes()).await;
                    return 2;
                };
                chdir = Some(d.clone());
            } else if let Some(d) = a.strip_prefix("--directory=") {
                chdir = Some(String::from(d));
            } else if a == "--file" {
                i += 1;
                let Some(f) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("tar", "--file").as_bytes()).await;
                    return 2;
                };
                file = Some(f.clone());
            } else if let Some(f) = a.strip_prefix("--file=") {
                file = Some(String::from(f));
            } else {
                let _ = ctx.write_stderr(prontobox::help::invalid_opt("tar", a).as_bytes()).await;
                return 2;
            }
        } else if !opts_done && a.starts_with('-') && a.len() > 1 {
            let cs = a[1..].as_bytes();
            let mut j = 0;
            while j < cs.len() {
                match cs[j] {
                    b'c' => create = true,
                    b'x' => extract = true,
                    b't' => list = true,
                    b'z' => comp = Some(Codec::Gzip),
                    b'j' => comp = Some(Codec::Bzip2),
                    b'J' => comp = Some(Codec::Xz),
                    b'v' => verbose = true,
                    b'p' => preserve = true,
                    b'O' => to_stdout = true,
                    b'f' | b'C' => {
                        let flag = char::from(cs[j]);
                        let opt = format!("-{flag}");
                        let val = if j + 1 < cs.len() {
                            a[2 + j..].to_string()
                        } else {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                let _ = ctx.write_stderr(prontobox::help::missing_arg("tar", &opt).as_bytes()).await;
                                return 2;
                            };
                            v.clone()
                        };
                        if flag == 'f' { file = Some(val); } else { chdir = Some(val); }
                        break;
                    }
                    o => {
                        let _ = ctx.write_stderr(prontobox::help::invalid_short("tar", char::from(o)).as_bytes()).await;
                        return 2;
                    }
                }
                j += 1;
            }
        } else if i == 0 && !args[0].contains('/') && args[0].bytes().all(|b| matches!(b, b'c'|b'x'|b't'|b'z'|b'j'|b'J'|b'v'|b'f'|b'p'|b'O'|b'C')) {
            // classic `tar czf out.tgz dir` form
            for &b in a.as_bytes() {
                match b {
                    b'c' => create = true,
                    b'x' => extract = true,
                    b't' => list = true,
                    b'z' => comp = Some(Codec::Gzip),
                    b'j' => comp = Some(Codec::Bzip2),
                    b'J' => comp = Some(Codec::Xz),
                    b'v' => verbose = true,
                    b'p' => preserve = true,
                    b'O' => to_stdout = true,
                    b'f' | b'C' => {
                        let opt = format!("-{}", char::from(b));
                        i += 1;
                        let Some(v) = args.get(i) else {
                            let _ = ctx.write_stderr(prontobox::help::missing_arg("tar", &opt).as_bytes()).await;
                            return 2;
                        };
                        if b == b'f' { file = Some(v.clone()); } else { chdir = Some(v.clone()); }
                    }
                    _ => {}
                }
            }
        } else {
            members.push(a.clone());
        }
        i += 1;
    }

    if !create && !extract && !list {
        let _ = ctx.write_stderr(prontobox::help::try_help("tar", "you must specify one of -c, -x, -t").as_bytes()).await;
        return 2;
    }

    if create {
        if members.is_empty() { let _ = ctx.write_stderr(b"tar: empty archive refused\n").await; return 2; }
        let mut tar_bytes = Vec::new();
        let mut collected = Vec::new();
        for m in &members {
            if let Err(e) = collect_tar_paths(ctx, &chdir, m, &mut collected).await {
                let _ = ctx.write_stderr(format!("tar: {e}\n").as_bytes()).await;
                return 2;
            }
        }
        for (rel, kind, mode, mtime) in collected {
            let full = join_base(&chdir, &rel);
            if verbose { let _ = ctx.write_stderr(format!("{rel}\n").as_bytes()).await; }
            if kind == DIR {
                let dname = if rel.ends_with('/') { rel } else { format!("{rel}/") };
                append_tar_entry(&mut tar_bytes, &dname, mode, mtime, b'5', "", &[]);
            } else if kind == SYMLINK_KIND {
                let hp = normalize_host_rel(&ctx.cwd(), &full);
                let (op, ldata) = ctx.bridge().call(pronto_cli::proto::READLINK, hp.into_bytes()).await;
                let target = if op == pronto_cli::proto::DONE && ldata.len() > 1 { String::from_utf8_lossy(&ldata[1..]).into_owned() } else { String::new() };
                append_tar_entry(&mut tar_bytes, &rel, mode, mtime, b'2', &target, &[]);
            } else {
                let data = match ctx.read_file(&full).await {
                    Ok(b) => b,
                    Err(e) => { let _ = ctx.write_stderr(format!("tar: {full}: {e}\n").as_bytes()).await; return 2; }
                };
                append_tar_entry(&mut tar_bytes, &rel, mode, mtime, b'0', "", &data);
            }
        }
        tar_bytes.resize(tar_bytes.len() + 1024, 0);
        let final_bytes = match comp {
            Some(Codec::Gzip) => {
                let mut enc = GzEncoder::new(Vec::new(), Compression::default());
                let _ = enc.write_all(&tar_bytes);
                enc.finish().unwrap_or_default()
            }
            Some(Codec::Bzip2) => crabz2::compress(&tar_bytes, crabz2::Level::DEFAULT),
            Some(Codec::Xz) => {
                let mut out = Vec::new();
                let mut r = BufReader::new(&tar_bytes[..]);
                let _ = lzma_rs::xz_compress(&mut r, &mut out);
                out
            }
            None => tar_bytes,
        };
        match file.as_deref() {
            None | Some("-") => { let _ = ctx.write_stdout(&final_bytes).await; }
            Some(out_f) => {
                let hp = normalize_host_rel(&ctx.cwd(), out_f);
                if let Err(e) = write_file_atomic(ctx, &hp, 0o644, &final_bytes).await {
                    let _ = ctx.write_stderr(format!("tar: {out_f}: {e}\n").as_bytes()).await;
                    return 2;
                }
                ctx.on_mutated().await;
            }
        }
        return 0;
    }

    if !extract && !list {
        let _ = ctx.write_stderr(b"tar: must specify -c, -x, or -t\n").await;
        return 2;
    }

    let raw = match file.as_deref() {
        None | Some("-") => match ctx.read_stdin_all().await {
            Ok(b) => b,
            Err(e) => { let _ = ctx.write_stderr(format!("tar: {e}\n").as_bytes()).await; return 2; }
        },
        Some(f) => match ctx.read_file(f).await {
            Ok(b) => b,
            Err(e) => { let _ = ctx.write_stderr(format!("tar: {f}: {e}\n").as_bytes()).await; return 2; }
        },
    };
    let auto = comp.or_else(|| {
        if raw.starts_with(&[0x1f, 0x8b]) { Some(Codec::Gzip) }
        else if raw.starts_with(b"BZh") { Some(Codec::Bzip2) }
        else if raw.starts_with(&[0xfd, b'7', b'z', b'X', b'Z', 0x00]) { Some(Codec::Xz) }
        else { None }
    });
    let tar_data = match auto {
        Some(c) => match codec_decompress(c, &raw) {
            Ok(v) => v,
            Err(e) => { let _ = ctx.write_stderr(format!("tar: decompression failed: {e}\n").as_bytes()).await; return 2; }
        },
        None => raw,
    };

    if tar_data.len() < 512 {
        let _ = ctx.write_stderr(b"tar: short archive\n").await;
        return 2;
    }
    let mut pos = 0usize;
    let mut saw_eof = false;
    let mut pax_path: Option<String> = None;
    let mut gnu_longname: Option<String> = None;
    while pos + 512 <= tar_data.len() {
        let hdr = &tar_data[pos..pos + 512];
        pos += 512;
        if hdr.iter().all(|&b| b == 0) {
            saw_eof = true;
            break;
        }
        let name_end = hdr[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let base_name = String::from_utf8_lossy(&hdr[..name_end]).into_owned();
        let pref_end = hdr[345..500].iter().position(|&b| b == 0).unwrap_or(155);
        let prefix = if hdr[257..262] == *b"ustar" && pref_end > 0 {
            Some(String::from_utf8_lossy(&hdr[345..345 + pref_end]).into_owned())
        } else { None };
        let full_raw = pax_path.take().or_else(|| gnu_longname.take()).unwrap_or_else(|| match prefix {
            Some(p) => format!("{p}/{base_name}"),
            None => base_name,
        });
        let mode = tar_octal(&hdr[100..108]) as u32;
        let size = tar_octal(&hdr[124..136]) as usize;
        let mtime = tar_octal(&hdr[136..148]);
        let typeflag = hdr[156];
        let link_end = hdr[157..257].iter().position(|&b| b == 0).unwrap_or(100);
        let linkname = String::from_utf8_lossy(&hdr[157..157 + link_end]).into_owned();
        if pos + size > tar_data.len() {
            let _ = ctx.write_stderr(b"tar: unexpected EOF in archive\n").await;
            return 2;
        }
        let body = &tar_data[pos..pos + size];
        let padded = (size + 511) & !511;
        if pos + padded > tar_data.len() {
            let _ = ctx.write_stderr(b"tar: unexpected EOF in archive\n").await;
            return 2;
        }
        pos += padded;

        if typeflag == b'x' || typeflag == b'g' {
            let s = String::from_utf8_lossy(body);
            for line in s.lines() {
                if let Some((_, kv)) = line.split_once(' ') {
                    if let Some(p) = kv.strip_prefix("path=") { pax_path = Some(p.to_string()); }
                }
            }
            continue;
        }
        if typeflag == b'L' {
            gnu_longname = Some(String::from_utf8_lossy(body).trim_end_matches('\0').to_string());
            continue;
        }

        let Some(clean) = sanitize_archive_path(&full_raw, strip) else {
            let _ = ctx.write_stderr(format!("tar: unsafe path refused: '{full_raw}'\n").as_bytes()).await;
            return 2;
        };
        if clean.is_empty() { continue; }
        if !members.is_empty() && !members.iter().any(|m| clean == *m || clean.starts_with(&format!("{m}/"))) {
            continue;
        }
        if list {
            if verbose {
                let kind_ch = match typeflag {
                    b'5' => 'd',
                    b'2' => 'l',
                    _ => '-',
                };
                let _ = ctx.write_stdout(format!("{kind_ch}{:03o} {:>8} {clean}\n", mode & 0o777, size).as_bytes()).await;
            } else {
                let _ = ctx.write_stdout(format!("{clean}\n").as_bytes()).await;
            }
            continue;
        }
        if extract {
            if verbose { let _ = ctx.write_stderr(format!("{clean}\n").as_bytes()).await; }
            if to_stdout {
                if typeflag == 0 || typeflag == b'0' { let _ = ctx.write_stdout(body).await; }
                continue;
            }
            let target = join_base(&chdir, &clean);
            let htarget = normalize_host_rel(&ctx.cwd(), &target);
            if typeflag == b'5' || (typeflag == 0 && full_raw.ends_with('/')) {
                if let Err(e) = ensure_dir_parents(ctx, &htarget, if preserve { mode } else { 0o755 }).await {
                    let _ = ctx.write_stderr(format!("tar: {target}: {e}\n").as_bytes()).await;
                    return 2;
                }
            } else if typeflag == b'2' {
                if sanitize_archive_path(&linkname, 0).is_none() {
                    let _ = ctx.write_stderr(format!("tar: unsafe symlink target '{linkname}' refused\n").as_bytes()).await;
                    return 2;
                }
                let parent = host_parent_dir(&htarget);
                if let Err(e) = ensure_dir_parents(ctx, parent, 0o755).await {
                    let _ = ctx.write_stderr(format!("tar: {target}: {e}\n").as_bytes()).await;
                    return 2;
                }
                let mut sreq = Vec::with_capacity(2 + linkname.len() + htarget.len());
                sreq.extend_from_slice(&(linkname.len() as u16).to_le_bytes());
                sreq.extend_from_slice(linkname.as_bytes());
                sreq.extend_from_slice(htarget.as_bytes());
                let (sop, sdata) = ctx.bridge().call(SYMLINK, sreq).await;
                if sop == ERROR {
                    let _ = ctx.write_stderr(format!("tar: {target}: {}\n", String::from_utf8_lossy(&sdata)).as_bytes()).await;
                    return 2;
                }
            } else if typeflag == b'1' {
                let Some(clean_src) = sanitize_archive_path(&linkname, strip) else {
                    let _ = ctx.write_stderr(format!("tar: unsafe hardlink target '{linkname}' refused\n").as_bytes()).await;
                    return 2;
                };
                let src_target = join_base(&chdir, &clean_src);
                let hsrc = normalize_host_rel(&ctx.cwd(), &src_target);
                let parent = host_parent_dir(&htarget);
                if let Err(e) = ensure_dir_parents(ctx, parent, 0o755).await {
                    let _ = ctx.write_stderr(format!("tar: {target}: {e}\n").as_bytes()).await;
                    return 2;
                }
                let mut lreq = Vec::with_capacity(2 + hsrc.len() + htarget.len());
                lreq.extend_from_slice(&(hsrc.len() as u16).to_le_bytes());
                lreq.extend_from_slice(hsrc.as_bytes());
                lreq.extend_from_slice(htarget.as_bytes());
                let (lop, ldata) = ctx.bridge().call(LINK, lreq).await;
                if lop == ERROR {
                    let _ = ctx.write_stderr(format!("tar: {target}: {}\n", String::from_utf8_lossy(&ldata)).as_bytes()).await;
                    return 2;
                }
            } else if typeflag == 0 || typeflag == b'0' || typeflag == b'7' {
                let parent = host_parent_dir(&htarget);
                if let Err(e) = ensure_dir_parents(ctx, parent, 0o755).await {
                    let _ = ctx.write_stderr(format!("tar: {target}: {e}\n").as_bytes()).await;
                    return 2;
                }
                if let Err(e) = write_file_atomic(ctx, &htarget, if preserve { mode } else { 0o644 }, body).await {
                    let _ = ctx.write_stderr(format!("tar: {target}: {e}\n").as_bytes()).await;
                    return 2;
                }
                if preserve && mtime > 0 {
                    let mut mreq = Vec::with_capacity(21 + htarget.len());
                    mreq.push(META_MODE | META_MTIME);
                    mreq.extend_from_slice(&mode.to_le_bytes());
                    mreq.extend_from_slice(&0u64.to_le_bytes());
                    mreq.extend_from_slice(&(mtime * 1_000_000_000).to_le_bytes());
                    mreq.extend_from_slice(htarget.as_bytes());
                    let _ = ctx.bridge().call(SET_META, mreq).await;
                }
            } else {
                let _ = ctx.write_stderr(format!("tar: unsupported entry type '{}' for '{clean}'\n", char::from(typeflag)).as_bytes()).await;
                return 2;
            }
        }
    }
    if !saw_eof && pos < tar_data.len() {
        let _ = ctx.write_stderr(b"tar: unexpected EOF in archive\n").await;
        return 2;
    }
    if extract { ctx.on_mutated().await; }
    0
}

// ---------------- UNZIP (PKZIP local file headers + Store/Deflate + CRC32) ----------------
fn le16(b: &[u8]) -> u16 { u16::from_le_bytes([b[0], b[1]]) }
fn le32(b: &[u8]) -> u32 { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) }

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xedb88320 } else { crc >> 1 };
        }
    }
    !crc
}

pub async fn run_unzip(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut list_only = false;
    let mut to_stdout = false;
    let mut quiet = false;
    let mut test_only = false;
    let mut never_overwrite = false;
    let mut dest_dir: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    let mut opts_done = false;

    while i < args.len() {
        let a = &args[i];
        if !opts_done && a == "--" { opts_done = true; i += 1; continue; }
        if !opts_done && a == "--help" {
            let _ = ctx.write_stdout(prontobox::help::full_help("unzip").unwrap_or_default().as_bytes()).await;
            return 0;
        }
        if !opts_done && a.starts_with("--") {
            let _ = ctx.write_stderr(prontobox::help::invalid_opt("unzip", a).as_bytes()).await;
            return 1;
        } else if !opts_done && a.starts_with('-') && a.len() > 1 {
            let mut chars = a[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    'l' => list_only = true,
                    'p' => to_stdout = true,
                    'q' => quiet = true,
                    't' => test_only = true,
                    'o' => never_overwrite = false,
                    'n' => never_overwrite = true,
                    'd' => {
                        let rest: String = chars.collect();
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(d) = args.get(i) else {
                                let _ = ctx.write_stderr(prontobox::help::missing_arg("unzip", "-d").as_bytes()).await;
                                return 1;
                            };
                            d.clone()
                        };
                        dest_dir = Some(val);
                        break;
                    }
                    _ => {
                        let _ = ctx.write_stderr(prontobox::help::invalid_short("unzip", c).as_bytes()).await;
                        return 1;
                    }
                }
            }
        } else {
            positional.push(a.clone());
        }
        i += 1;
    }

    let Some(zip_path) = positional.first() else {
        let _ = ctx.write_stderr(prontobox::help::missing_operand("unzip").as_bytes()).await;
        return 1;
    };
    let members = &positional[1..];
    let raw = if zip_path == "-" {
        match ctx.read_stdin_all().await {
            Ok(b) => b,
            Err(e) => { let _ = ctx.write_stderr(format!("unzip: {e}\n").as_bytes()).await; return 1; }
        }
    } else {
        match ctx.read_file(zip_path).await {
            Ok(b) => b,
            Err(e) => { let _ = ctx.write_stderr(format!("unzip: {zip_path}: {e}\n").as_bytes()).await; return 1; }
        }
    };

    // Parse Central Directory from EOCD (`PK\x05\x06`) when present for authoritative sizes/names
    let Some(ep) = (0..raw.len().saturating_sub(21)).rev().find(|&p| &raw[p..p + 4] == b"PK\x05\x06") else {
        let _ = ctx.write_stderr(b"unzip: cannot find zipfile directory\n").await;
        return 1;
    };
    let mut items: Vec<(String, u16, u32, usize, usize, usize)> = Vec::new(); // name, method, crc, comp_sz, uncomp_sz, local_off
    {
        let cd_count = le16(&raw[ep + 10..ep + 12]) as usize;
        let cd_off = le32(&raw[ep + 16..ep + 20]) as usize;
        let mut p = cd_off;
        for _ in 0..cd_count {
            if p + 46 > raw.len() || &raw[p..p + 4] != b"PK\x01\x02" { break; }
            let method = le16(&raw[p + 10..p + 12]);
            let crc = le32(&raw[p + 16..p + 20]);
            let comp_sz = le32(&raw[p + 20..p + 24]) as usize;
            let uncomp_sz = le32(&raw[p + 24..p + 28]) as usize;
            let nlen = le16(&raw[p + 28..p + 30]) as usize;
            let xlen = le16(&raw[p + 30..p + 32]) as usize;
            let clen = le16(&raw[p + 32..p + 34]) as usize;
            let local_off = le32(&raw[p + 42..p + 46]) as usize;
            if p + 46 + nlen > raw.len() { break; }
            let name = String::from_utf8_lossy(&raw[p + 46..p + 46 + nlen]).into_owned();
            items.push((name, method, crc, comp_sz, uncomp_sz, local_off));
            p += 46 + nlen + xlen + clen;
        }
    }

    if list_only {
        let mut out = String::from("  Length     Name\n---------  ----\n");
        let mut total_sz = 0usize;
        let mut count = 0usize;
        for (name, _, _, _, usz, _) in &items {
            if !members.is_empty() && !members.iter().any(|m| m == name) { continue; }
            out.push_str(&format!("{usz:9}  {name}\n"));
            total_sz += usz;
            count += 1;
        }
        out.push_str(&format!("---------  -------\n{total_sz:9}  {count} files\n"));
        let _ = ctx.write_stdout(out.as_bytes()).await;
        return 0;
    }

    for (name, method, crc, comp_sz, _usz, local_off) in items {
        if !members.is_empty() && !members.iter().any(|m| m == &name) { continue; }
        let Some(clean) = sanitize_archive_path(&name, 0) else {
            let _ = ctx.write_stderr(format!("unzip: unsafe path refused: '{name}'\n").as_bytes()).await;
            return 1;
        };
        if local_off + 30 > raw.len() || &raw[local_off..local_off + 4] != b"PK\x03\x04" {
            let _ = ctx.write_stderr(b"unzip: corrupt local header\n").await;
            return 1;
        }
        let ln = le16(&raw[local_off + 26..local_off + 28]) as usize;
        let lx = le16(&raw[local_off + 28..local_off + 30]) as usize;
        let data_start = local_off + 30 + ln + lx;
        if data_start + comp_sz > raw.len() {
            let _ = ctx.write_stderr(b"unzip: truncated zip data\n").await;
            return 1;
        }
        let comp_slice = &raw[data_start..data_start + comp_sz];
        if name.ends_with('/') {
            if !to_stdout && !test_only {
                let dpath = normalize_host_rel(&ctx.cwd(), &join_base(&dest_dir, &clean));
                if let Err(e) = ensure_dir_parents(ctx, &dpath, 0o755).await {
                    let _ = ctx.write_stderr(format!("unzip: {e}\n").as_bytes()).await;
                    return 1;
                }
            }
            continue;
        }
        let plain = match method {
            0 => comp_slice.to_vec(),
            8 => {
                let mut dec = DeflateDecoder::new(comp_slice);
                let mut buf = Vec::new();
                if let Err(e) = dec.read_to_end(&mut buf) {
                    let _ = ctx.write_stderr(format!("unzip: {name}: inflate error: {e}\n").as_bytes()).await;
                    return 1;
                }
                buf
            }
            other => {
                let _ = ctx.write_stderr(format!("unzip: unsupported compression method {other}\n").as_bytes()).await;
                return 1;
            }
        };
        if crc32_ieee(&plain) != crc {
            let _ = ctx.write_stderr(format!("unzip: {name}: CRC mismatch\n").as_bytes()).await;
            return 1;
        }
        if test_only { continue; }
        if to_stdout {
            let _ = ctx.write_stdout(&plain).await;
        } else {
            let target = join_base(&dest_dir, &clean);
            let htarget = normalize_host_rel(&ctx.cwd(), &target);
            if never_overwrite {
                let (sop, _) = ctx.bridge().call(STAT, htarget.as_bytes().to_vec()).await;
                if sop == ENTRIES {
                    continue;
                }
            }
            let parent = host_parent_dir(&htarget);
            if let Err(e) = ensure_dir_parents(ctx, parent, 0o755).await {
                let _ = ctx.write_stderr(format!("unzip: {target}: {e}\n").as_bytes()).await;
                return 1;
            }
            if !quiet { let _ = ctx.write_stdout(format!("  inflating: {target}\n").as_bytes()).await; }
            if let Err(e) = write_file_atomic(ctx, &htarget, 0o644, &plain).await {
                let _ = ctx.write_stderr(format!("unzip: {target}: {e}\n").as_bytes()).await;
                return 1;
            }
        }
    }
    if !to_stdout && !test_only { ctx.on_mutated().await; }
    0
}

// ---------------- CPIO (SVR4 newc `070701`) ----------------
fn push_newc_hdr(out: &mut Vec<u8>, ino: u32, mode: u32, size: usize, namesize: usize) {
    let hdr = format!(
        "070701{ino:08x}{mode:08x}00000000000000000000000100000000{size:08x}00000000000000000000000000000000{namesize:08x}00000000"
    );
    out.extend_from_slice(hdr.as_bytes());
}

fn pad4(out: &mut Vec<u8>) {
    let rem = out.len() % 4;
    if rem != 0 { out.resize(out.len() + (4 - rem), 0); }
}

pub async fn run_cpio(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut create = false;
    let mut extract = false;
    let mut list = false;
    let mut pass_mode = false;
    let mut nul_names = false;
    let mut file: Option<String> = None;
    let mut make_dirs = false;
    let mut verbose = false;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    let mut opts_done = false;

    while i < args.len() {
        let a = &args[i];
        if !opts_done && a == "--" { opts_done = true; i += 1; continue; }
        if !opts_done && a == "--help" {
            let _ = ctx.write_stdout(prontobox::help::full_help("cpio").unwrap_or_default().as_bytes()).await;
            return 0;
        }
        if !opts_done && a.starts_with("--") {
            if a == "--create" { create = true; }
            else if a == "--extract" { extract = true; }
            else if a == "--list" { list = true; }
            else if a == "--pass-through" { pass_mode = true; }
            else if a == "--make-directories" { make_dirs = true; }
            else if a == "--verbose" { verbose = true; }
            else if a == "--null" { nul_names = true; }
            else if a == "--file" {
                i += 1;
                let Some(f) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("cpio", "--file").as_bytes()).await;
                    return 2;
                };
                file = Some(f.clone());
            } else if let Some(f) = a.strip_prefix("--file=") {
                file = Some(String::from(f));
            } else if a == "--format" {
                i += 1;
                let Some(fmt) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("cpio", "--format").as_bytes()).await;
                    return 2;
                };
                if fmt != "newc" {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("cpio", "archive format", fmt).as_bytes()).await;
                    return 2;
                }
            } else if let Some(fmt) = a.strip_prefix("--format=") {
                if fmt != "newc" {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("cpio", "archive format", fmt).as_bytes()).await;
                    return 2;
                }
            } else {
                let _ = ctx.write_stderr(prontobox::help::invalid_opt("cpio", a).as_bytes()).await;
                return 2;
            }
        } else if !opts_done && a.starts_with('-') && a.len() > 1 {
            let mut chars = a[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    'o' => create = true,
                    'i' => extract = true,
                    't' => list = true,
                    'p' => pass_mode = true,
                    'd' => make_dirs = true,
                    'v' => verbose = true,
                    '0' => nul_names = true,
                    'm' | 'u' | 'c' => {}
                    'F' | 'H' => {
                        let rest: String = chars.collect();
                        let opt = format!("-{c}");
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                let _ = ctx.write_stderr(prontobox::help::missing_arg("cpio", &opt).as_bytes()).await;
                                return 2;
                            };
                            v.clone()
                        };
                        if c == 'F' {
                            file = Some(val);
                        } else if val != "newc" {
                            let _ = ctx.write_stderr(prontobox::help::invalid_arg("cpio", "archive format", &val).as_bytes()).await;
                            return 2;
                        }
                        break;
                    }
                    _ => {
                        let _ = ctx.write_stderr(prontobox::help::invalid_short("cpio", c).as_bytes()).await;
                        return 2;
                    }
                }
            }
        } else {
            positional.push(a.clone());
        }
        i += 1;
    }

    if !create && !extract && !list && !pass_mode {
        let _ = ctx.write_stderr(prontobox::help::try_help("cpio", "you must specify one of -o, -i, -t, -p").as_bytes()).await;
        return 2;
    }

    if pass_mode {
        let Some(dest) = positional.first() else {
            let _ = ctx.write_stderr(prontobox::help::missing_operand("cpio").as_bytes()).await;
            return 2;
        };
        let list_bytes = match ctx.read_stdin_all().await {
            Ok(b) => b,
            Err(e) => { let _ = ctx.write_stderr(format!("cpio: stdin: {e}\n").as_bytes()).await; return 2; }
        };
        let hdest = normalize_host_rel(&ctx.cwd(), dest);
        if let Err(e) = ensure_dir_parents(ctx, &hdest, 0o755).await {
            let _ = ctx.write_stderr(format!("cpio: {dest}: {e}\n").as_bytes()).await; return 2;
        }
        let entries_list: Vec<String> = if nul_names {
            list_bytes.split(|&b| b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect()
        } else {
            String::from_utf8_lossy(&list_bytes).lines().map(|l| String::from(l.trim())).filter(|l| !l.is_empty()).collect()
        };
        for raw_path in entries_list {
            let clean = match sanitize_archive_path(&raw_path, 0) { Some(c) if !c.is_empty() && c != "." => c, _ => continue };
            let bytes = match ctx.read_file(&clean).await {
                Ok(b) => b,
                Err(e) => { let _ = ctx.write_stderr(format!("cpio: {clean}: {e}\n").as_bytes()).await; return 2; }
            };
            let target = format!("{}/{}", dest.trim_end_matches('/'), clean);
            let ht = normalize_host_rel(&ctx.cwd(), &target);
            if make_dirs {
                if let Err(e) = ensure_dir_parents(ctx, host_parent_dir(&ht), 0o755).await {
                    let _ = ctx.write_stderr(format!("cpio: {target}: {e}\n").as_bytes()).await;
                    return 2;
                }
            }
            if let Err(e) = write_file_atomic(ctx, &ht, 0o644, &bytes).await {
                let _ = ctx.write_stderr(format!("cpio: {target}: {e}\n").as_bytes()).await;
                return 2;
            }
            if verbose { let _ = ctx.write_stderr(format!("{target}\n").as_bytes()).await; }
        }
        ctx.on_mutated().await;
        return 0;
    }

    if create {
        let list_bytes = match ctx.read_stdin_all().await {
            Ok(b) => b,
            Err(e) => { let _ = ctx.write_stderr(format!("cpio: stdin: {e}\n").as_bytes()).await; return 2; }
        };
        let mut out = Vec::new();
        let mut ino = 1u32;
        let entries_list: Vec<String> = if nul_names {
            list_bytes.split(|&b| b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect()
        } else {
            String::from_utf8_lossy(&list_bytes).lines().map(|l| String::from(l.trim())).filter(|l| !l.is_empty()).collect()
        };
        for path in entries_list {
            let hp = normalize_host_rel(&ctx.cwd(), &path);
            let (op, sdata) = ctx.bridge().call(STAT_FOLLOW, hp.into_bytes()).await;
            if op != ENTRIES { let _ = ctx.write_stderr(format!("cpio: {path}: {}\n", String::from_utf8_lossy(&sdata)).as_bytes()).await; return 2; }
            let ent = entries(&sdata).into_iter().next().unwrap();
            let (mode, data) = if ent.kind == DIR {
                (0o040000 | (ent.mode & 0o7777), Vec::new())
            } else {
                let d = match ctx.read_file(&path).await {
                    Ok(b) => b,
                    Err(e) => { let _ = ctx.write_stderr(format!("cpio: {path}: {e}\n").as_bytes()).await; return 2; }
                };
                (0o100000 | (ent.mode & 0o7777), d)
            };
            let nsz = path.len() + 1;
            push_newc_hdr(&mut out, ino, mode, data.len(), nsz);
            ino += 1;
            out.extend_from_slice(path.as_bytes());
            out.push(0);
            pad4(&mut out);
            out.extend_from_slice(&data);
            pad4(&mut out);
            if verbose { let _ = ctx.write_stderr(format!("{path}\n").as_bytes()).await; }
        }
        let trailer = "TRAILER!!!";
        push_newc_hdr(&mut out, 0, 0, 0, trailer.len() + 1);
        out.extend_from_slice(trailer.as_bytes());
        out.push(0);
        pad4(&mut out);
        match file.as_deref() {
            None | Some("-") => { let _ = ctx.write_stdout(&out).await; }
            Some(f) => {
                let hp = normalize_host_rel(&ctx.cwd(), f);
                if let Err(e) = write_file_atomic(ctx, &hp, 0o644, &out).await {
                    let _ = ctx.write_stderr(format!("cpio: {f}: {e}\n").as_bytes()).await;
                    return 2;
                }
                ctx.on_mutated().await;
            }
        }
        return 0;
    }

    if extract || list {
        let raw = match file.as_deref() {
            None | Some("-") => match ctx.read_stdin_all().await {
                Ok(b) => b,
                Err(e) => { let _ = ctx.write_stderr(format!("cpio: stdin: {e}\n").as_bytes()).await; return 2; }
            },
            Some(f) => match ctx.read_file(f).await {
                Ok(b) => b,
                Err(e) => { let _ = ctx.write_stderr(format!("cpio: {f}: {e}\n").as_bytes()).await; return 2; }
            },
        };
        let mut p = 0usize;
        let mut saw_trailer = false;
        while p < raw.len() {
            if p + 110 > raw.len() {
                let _ = ctx.write_stderr(b"cpio: premature end of archive\n").await;
                return 2;
            }
            if &raw[p..p + 6] != b"070701" {
                let _ = ctx.write_stderr(b"cpio: invalid newc header\n").await;
                return 2;
            }
            let parse_hex = |off: usize| -> u32 {
                u32::from_str_radix(core::str::from_utf8(&raw[off..off + 8]).unwrap_or("0"), 16).unwrap_or(0)
            };
            let mode = parse_hex(p + 14);
            let fsize = parse_hex(p + 54) as usize;
            let nsize = parse_hex(p + 94) as usize;
            p += 110;
            if p + nsize > raw.len() {
                let _ = ctx.write_stderr(b"cpio: premature end of archive\n").await;
                return 2;
            }
            let name = String::from_utf8_lossy(&raw[p..p + nsize]).trim_end_matches('\0').to_string();
            let p_name_end = (p + nsize + 3) & !3;
            if p_name_end > raw.len() || p_name_end + fsize > raw.len() {
                let _ = ctx.write_stderr(b"cpio: premature end of archive\n").await;
                return 2;
            }
            p = p_name_end;
            let body = &raw[p..p + fsize];
            let p_data_end = (p + fsize + 3) & !3;
            if p_data_end > raw.len() {
                let _ = ctx.write_stderr(b"cpio: premature end of archive\n").await;
                return 2;
            }
            p = p_data_end;
            if name == "TRAILER!!!" {
                saw_trailer = true;
                break;
            }
            let Some(clean) = sanitize_archive_path(&name, 0) else {
                let _ = ctx.write_stderr(format!("cpio: unsafe path refused: '{name}'\n").as_bytes()).await;
                return 2;
            };
            if list {
                let _ = ctx.write_stdout(format!("{clean}\n").as_bytes()).await;
                continue;
            }
            let ht = normalize_host_rel(&ctx.cwd(), &clean);
            if (mode & 0o170000) == 0o040000 {
                let _ = ensure_dir_parents(ctx, &ht, 0o755).await;
            } else {
                if make_dirs { let _ = ensure_dir_parents(ctx, host_parent_dir(&ht), 0o755).await; }
                let file_mode = {
                    let m = mode & 0o777;
                    if m == 0 { 0o644 } else { m }
                };
                if let Err(e) = write_file_atomic(ctx, &ht, file_mode, body).await {
                    let _ = ctx.write_stderr(format!("cpio: {clean}: {e}\n").as_bytes()).await;
                    return 2;
                }
            }
            if verbose { let _ = ctx.write_stderr(format!("{clean}\n").as_bytes()).await; }
        }
        if !saw_trailer {
            let _ = ctx.write_stderr(b"cpio: premature end of archive\n").await;
            return 2;
        }
        if extract { ctx.on_mutated().await; }
        return 0;
    }

    let _ = (BTreeMap::<String, ()>::new(), MKDIR);
    2
}
