//! cp [-r|-R] [-a] [-d] [-p] [-P] [-L] [-H] [-n|--dry-run] [--no-clobber] [-v] [-t DIR] [-T] SRC... DST.
use crate::common::{
    base_name, emit_commit_temp, emit_mkdir, emit_set_meta, emit_symlink, emit_temp_create,
    emit_u32, emit_write_file, err_msg, join_path, parent_dir, trim_trailing_slashes,
};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, Out, CLOSE_FILE, COMMIT_NO_REPLACE, DIR, LIST, META_ATIME, META_MODE, META_MTIME,
    OPEN_READ, READLINK, READ_FILE, STAT, STAT_FOLLOW, STDERR, STDOUT, SYMLINK_KIND,
};

#[derive(Clone)]
struct SrcEntry {
    src: String,
    dst: String,
    kind: u8,
    mode: u32,
    size: u64,
    atime: u64,
    mtime: u64,
}

#[derive(Clone)]
struct ListTask {
    src_dir: String,
    dst_dir: String,
    root_dev: u64,
}

pub struct Cp {
    recursive: bool,
    preserve: bool,
    follow_links: bool,
    follow_cli: bool,
    dry_run: bool,
    no_clobber: bool,
    update: bool,
    verbose: bool,
    one_fs: bool,
    no_target_dir: bool,
    target_dir: Option<String>,
    operands: Vec<String>,
    dst_arg: String,
    dst_kind: Option<u8>,
    dst_mtime: Option<u64>,
    stating_dst: bool,
    stat_queue: VecDeque<String>,
    observed_roots: Vec<(String, proto::Entry)>,
    list_queue: VecDeque<ListTask>,
    follow_children: VecDeque<(String, String, u64)>,
    visited_dirs: Vec<(u64, u64)>,
    cur_child: Option<(String, u64)>,
    update_checks: VecDeque<SrcEntry>,
    cur_update_check: Option<SrcEntry>,
    planned: bool,
    mkdirs: VecDeque<SrcEntry>,
    symlinks: VecDeque<SrcEntry>,
    files: VecDeque<SrcEntry>,
    cur_src: String,
    cur_list: Option<ListTask>,
    cur_apply: Option<SrcEntry>,
    read_handle: Option<u32>,
    temp_handle: Option<u32>,
    copy_eof: bool,
    pending_chunk: Vec<u8>,
    conflict: Option<String>,
    need_set_meta: bool,
    failed: bool,
    rows: Vec<u8>,
}

impl Default for Cp {
    fn default() -> Self {
        Self {
            recursive: false,
            preserve: false,
            follow_links: true,
            follow_cli: false,
            dry_run: false,
            no_clobber: false,
            update: false,
            verbose: false,
            one_fs: false,
            no_target_dir: false,
            target_dir: None,
            operands: Vec::new(),
            dst_arg: String::new(),
            dst_kind: None,
            dst_mtime: None,
            stating_dst: false,
            stat_queue: VecDeque::new(),
            observed_roots: Vec::new(),
            list_queue: VecDeque::new(),
            follow_children: VecDeque::new(),
            visited_dirs: Vec::new(),
            cur_child: None,
            update_checks: VecDeque::new(),
            cur_update_check: None,
            planned: false,
            mkdirs: VecDeque::new(),
            symlinks: VecDeque::new(),
            files: VecDeque::new(),
            cur_src: String::new(),
            cur_list: None,
            cur_apply: None,
            read_handle: None,
            temp_handle: None,
            copy_eof: false,
            pending_chunk: Vec::new(),
            conflict: None,
            need_set_meta: false,
            failed: false,
            rows: Vec::new(),
        }
    }
}

const NAMES: &[&str] = &[
    "to_stat_follow", "to_stat", "to_list", "unplanned", "dry_run", "to_mkdir", "to_readlink",
    "to_copy_file", "copy_eof", "conflicted", "to_set_meta",
    "read_args", "request_stat_follow", "request_stat", "request_list", "plan", "print_plan",
    "request_mkdir", "request_readlink", "request_open_src", "finish",
    "observe_src", "fail_stat", "observe_stat", "observe_stat_err", "observe_listing",
    "fail_list", "apply_ok", "fail_apply", "request_symlink", "request_temp", "temp_created",
    "fail_temp", "ingest_chunk", "request_close_src", "request_write_temp", "request_read_src",
    "request_commit_temp", "record_commit", "refuse", "request_set_meta",
];

impl Cp {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["cp: ", msg, "\n"]));
        self.failed = true;
    }

    fn fail_cli(&mut self, msg: String) {
        self.out().text(STDERR, &msg);
        self.failed = true;
        self.planned = true;
    }

    fn dst_for_root(&self, src: &str) -> String {
        if !self.no_target_dir && (self.target_dir.is_some() || self.operands.len() > 1 || self.dst_kind == Some(DIR)) {
            join_path(&self.dst_arg, base_name(src))
        } else {
            self.dst_arg.clone()
        }
    }

    fn enqueue_observed(&mut self, src: String, dst: String, e: &proto::Entry, root_dev: u64) {
        let item = SrcEntry {
            src: src.clone(),
            dst: dst.clone(),
            kind: e.kind,
            mode: e.mode,
            size: e.size,
            atime: e.atime,
            mtime: e.mtime,
        };
        if e.kind == DIR {
            if !self.recursive {
                self.fail(&concat(&["-r not specified; omitting directory '", &src, "'"]));
                return;
            }
            if (self.follow_links || self.follow_cli) && e.ino != 0 {
                let id = (e.dev, e.ino);
                if self.visited_dirs.contains(&id) {
                    self.fail(&concat(&["cannot copy cyclic symbolic link '", &src, "'"]));
                    return;
                }
                self.visited_dirs.push(id);
            }
            if self.dst_kind == Some(DIR) {
                self.update_checks.push_back(item);
            } else {
                self.mkdirs.push_back(item);
            }
            self.list_queue.push_back(ListTask { src_dir: src, dst_dir: dst, root_dev });
        } else if e.kind == SYMLINK_KIND && !self.follow_links {
            self.symlinks.push_back(item);
        } else if self.update {
            self.update_checks.push_back(item);
        } else {
            self.files.push_back(item);
        }
    }
}

impl Rules for Cp {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_stat_follow" => {
                (self.follow_links && (!self.stat_queue.is_empty() || !self.follow_children.is_empty()))
                    || (self.follow_cli && !self.stat_queue.is_empty())
            }
            "to_stat" => {
                self.stating_dst
                    || (self.planned && !self.update_checks.is_empty())
                    || (!self.follow_links && !self.follow_cli && !self.stat_queue.is_empty())
            }
            "to_list" => self.planned && !self.list_queue.is_empty(),
            "unplanned" => !self.planned,
            "dry_run" => self.dry_run,
            "to_mkdir" => !self.failed && !self.mkdirs.is_empty(),
            "to_readlink" => !self.failed && !self.symlinks.is_empty(),
            "to_copy_file" => !self.failed && !self.files.is_empty(),
            "copy_eof" => self.copy_eof,
            "conflicted" => self.conflict.is_some(),
            "to_set_meta" => self.need_set_meta,
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                let args = proto::args(event.data);
                let mut paths = Vec::new();
                let mut literal = false;
                let mut i = 0;
                while i < args.len() {
                    let a = &args[i];
                    if !literal && a == "--" {
                        literal = true;
                    } else if !literal && a == "--help" {
                        self.out().text(STDOUT, &help::full_help("cp").unwrap_or_default());
                        self.planned = true;
                        return;
                    } else if !literal && a == "--dry-run" {
                        self.dry_run = true;
                    } else if !literal && a == "--recursive" {
                        self.recursive = true;
                    } else if !literal && a == "--preserve" {
                        self.preserve = true;
                    } else if !literal && a == "--no-dereference" {
                        self.follow_links = false;
                        self.follow_cli = false;
                    } else if !literal && a == "--dereference" {
                        self.follow_links = true;
                    } else if !literal && a == "--archive" {
                        self.recursive = true;
                        self.preserve = true;
                        self.follow_links = false;
                        self.follow_cli = false;
                    } else if !literal && a == "--force" {
                        // COMMIT_TEMP replaces regular targets atomically.
                    } else if !literal && a == "--no-clobber" {
                        self.no_clobber = true;
                    } else if !literal && a == "--update" {
                        self.update = true;
                    } else if !literal && a == "--verbose" {
                        self.verbose = true;
                    } else if !literal && a == "--one-file-system" {
                        self.one_fs = true;
                    } else if !literal && a == "--no-target-directory" {
                        self.no_target_dir = true;
                    } else if !literal && (a == "--target-directory" || a.starts_with("--target-directory=")) {
                        let v = if let Some(rest) = a.strip_prefix("--target-directory=") {
                            rest
                        } else if i + 1 < args.len() {
                            i += 1;
                            args[i].as_str()
                        } else {
                            self.fail_cli(help::missing_arg("cp", "--target-directory"));
                            return;
                        };
                        self.target_dir = Some(String::from(trim_trailing_slashes(v)));
                    } else if !literal && a.starts_with("--") {
                        self.fail_cli(help::invalid_opt("cp", a));
                        return;
                    } else if !literal && a.starts_with('-') && a.len() > 1 {
                        let chars: Vec<char> = a[1..].chars().collect();
                        let mut k = 0;
                        while k < chars.len() {
                            match chars[k] {
                                'a' => {
                                    self.recursive = true;
                                    self.preserve = true;
                                    self.follow_links = false;
                                    self.follow_cli = false;
                                }
                                'd' => {
                                    self.follow_links = false;
                                    self.follow_cli = false;
                                }
                                'r' | 'R' => self.recursive = true,
                                'p' => self.preserve = true,
                                'P' => {
                                    self.follow_links = false;
                                    self.follow_cli = false;
                                }
                                'L' => {
                                    self.follow_links = true;
                                    self.follow_cli = false;
                                }
                                'H' => {
                                    self.follow_links = false;
                                    self.follow_cli = true;
                                }
                                'f' => {}
                                'n' => self.dry_run = true,
                                'u' => self.update = true,
                                'v' => self.verbose = true,
                                'x' => self.one_fs = true,
                                'T' => self.no_target_dir = true,
                                't' => {
                                    let rest: String = chars[k + 1..].iter().collect();
                                    let val = if !rest.is_empty() {
                                        rest
                                    } else if i + 1 < args.len() {
                                        i += 1;
                                        args[i].clone()
                                    } else {
                                        self.fail_cli(help::missing_arg("cp", "-t"));
                                        return;
                                    };
                                    self.target_dir = Some(String::from(trim_trailing_slashes(&val)));
                                    break;
                                }
                                c => {
                                    self.fail_cli(help::invalid_short("cp", c));
                                    return;
                                }
                            }
                            k += 1;
                        }
                    } else {
                        paths.push(a.clone());
                    }
                    i += 1;
                }
                if let Some(td) = &self.target_dir {
                    if self.no_target_dir {
                        self.fail_cli(help::try_help("cp", "cannot combine --target-directory (-t) and --no-target-directory (-T)"));
                        return;
                    }
                    if paths.is_empty() {
                        self.fail_cli(help::missing_operand("cp"));
                        return;
                    }
                    self.dst_arg = td.clone();
                } else {
                    if paths.len() < 2 {
                        self.fail_cli(help::missing_operand("cp"));
                        return;
                    }
                    self.dst_arg = String::from(trim_trailing_slashes(&paths.pop().unwrap()));
                }
                if self.no_target_dir && paths.len() > 1 {
                    self.fail_cli(help::try_help("cp", "extra operand with -T"));
                    return;
                }
                self.operands = paths.into_iter().map(|p| String::from(trim_trailing_slashes(&p))).collect();
                self.stating_dst = true;
                self.stat_queue = self.operands.iter().cloned().collect();
            }
            "request_stat_follow" => {
                if let Some((src, dst, rdev)) = self.follow_children.pop_front() {
                    self.cur_src = src.clone();
                    self.cur_child = Some((dst, rdev));
                    self.out().text(STAT_FOLLOW, &src);
                } else {
                    self.cur_src = self.stat_queue.pop_front().unwrap_or_default();
                    self.cur_child = None;
                    let p = self.cur_src.clone();
                    self.out().text(STAT_FOLLOW, &p);
                }
            }
            "request_stat" => {
                if self.stating_dst {
                    let p = self.dst_arg.clone();
                    self.out().text(STAT, &p);
                } else if !self.stat_queue.is_empty() {
                    self.cur_src = self.stat_queue.pop_front().unwrap_or_default();
                    let p = self.cur_src.clone();
                    self.out().text(STAT, &p);
                } else {
                    let item = self.update_checks.pop_front().unwrap();
                    let p = item.dst.clone();
                    self.cur_update_check = Some(item);
                    self.out().text(STAT, &p);
                }
            }
            "observe_src" => {
                let e = proto::entries(event.data).into_iter().next().unwrap();
                if let Some((dst, rdev)) = self.cur_child.take() {
                    self.enqueue_observed(self.cur_src.clone(), dst, &e, rdev);
                } else {
                    self.observed_roots.push((self.cur_src.clone(), e));
                }
            }
            "fail_stat" => {
                self.cur_child = None;
                let msg = concat(&["cannot stat '", &self.cur_src, "': ", &err_msg(event.data, 0)]);
                self.fail(&msg);
            }
            "observe_stat" => {
                let e = proto::entries(event.data).into_iter().next().unwrap();
                if self.stating_dst {
                    self.stating_dst = false;
                    self.dst_kind = Some(e.kind);
                    self.dst_mtime = Some(e.mtime);
                } else if let Some(item) = self.cur_update_check.take() {
                    if item.kind == DIR {
                        if e.kind != DIR {
                            self.mkdirs.push_back(item);
                        }
                    } else if !self.update || item.mtime > e.mtime || e.kind == DIR {
                        self.files.push_back(item);
                    }
                } else {
                    self.observed_roots.push((self.cur_src.clone(), e));
                }
            }
            "observe_stat_err" => {
                if self.stating_dst {
                    self.stating_dst = false;
                    let msg = err_msg(event.data, 0);
                    if msg == "outside the working directory" {
                        self.fail(&concat(&["cannot stat '", &self.dst_arg, "': ", &msg]));
                    }
                    self.dst_kind = None;
                    self.dst_mtime = None;
                } else if let Some(item) = self.cur_update_check.take() {
                    let msg = err_msg(event.data, 0);
                    if msg == "outside the working directory" {
                        self.fail(&concat(&["cannot stat '", &item.dst, "': ", &msg]));
                    } else if item.kind == DIR {
                        self.mkdirs.push_back(item);
                    } else {
                        self.files.push_back(item);
                    }
                } else {
                    let msg = concat(&["cannot stat '", &self.cur_src, "': ", &err_msg(event.data, 0)]);
                    self.fail(&msg);
                }
            }
            "plan" => {
                self.planned = true;
                if (self.target_dir.is_some() || self.operands.len() > 1) && self.dst_kind != Some(DIR) {
                    self.fail(&concat(&["target '", &self.dst_arg, "' is not a directory"]));
                    return;
                }
                if self.no_target_dir && self.dst_kind == Some(DIR) && self.observed_roots.iter().any(|(_, e)| e.kind != DIR) {
                    self.fail(&concat(&["cannot overwrite directory '", &self.dst_arg, "' with non-directory"]));
                    return;
                }
                let roots = core::mem::take(&mut self.observed_roots);
                for (src, e) in roots {
                    let dst = self.dst_for_root(&src);
                    let rdev = e.dev;
                    self.enqueue_observed(src, dst, &e, rdev);
                }
            }
            "request_list" => {
                let task = self.list_queue.pop_front().unwrap();
                let p = task.src_dir.clone();
                self.cur_list = Some(task);
                self.out().text(LIST, &p);
            }
            "observe_listing" => {
                let task = self.cur_list.take().unwrap();
                let mut entries = proto::entries(event.data);
                entries.sort_by(|a, b| a.name.cmp(&b.name));
                for e in entries {
                    if self.one_fs && e.kind == DIR && e.dev != task.root_dev {
                        continue;
                    }
                    let src = join_path(&task.src_dir, &e.name);
                    let dst = join_path(&task.dst_dir, &e.name);
                    if self.follow_links && e.kind == SYMLINK_KIND {
                        self.follow_children.push_back((src, dst, task.root_dev));
                    } else {
                        self.enqueue_observed(src, dst, &e, task.root_dev);
                    }
                }
            }
            "fail_list" => {
                let task = self.cur_list.take().unwrap();
                self.fail(&concat(&["cannot open directory '", &task.src_dir, "': ", &err_msg(event.data, 0)]));
            }
            "print_plan" => {
                let mut lines = String::new();
                for m in &self.mkdirs {
                    lines.push_str(&concat(&["mkdir ", &m.dst, "\n"]));
                }
                for l in &self.symlinks {
                    lines.push_str(&concat(&["symlink ", &l.src, " -> ", &l.dst, "\n"]));
                }
                for f in &self.files {
                    lines.push_str(&concat(&["copy ", &f.src, " -> ", &f.dst, "\n"]));
                }
                if !lines.is_empty() { self.out().text(STDOUT, &lines); }
                let code = self.failed as u8;
                self.out().exit(code);
            }
            "request_mkdir" => {
                let item = self.mkdirs.pop_front().unwrap();
                let mode = if self.preserve { item.mode } else { 0o755 };
                let dst = item.dst.clone();
                self.cur_apply = Some(item);
                emit_mkdir(&mut self.out(), mode, &dst);
            }
            "request_readlink" => {
                let item = self.symlinks.pop_front().unwrap();
                let src = item.src.clone();
                self.cur_apply = Some(item);
                self.out().text(READLINK, &src);
            }
            "request_symlink" => {
                let target = String::from_utf8_lossy(&event.data[1..]).into_owned();
                let dst = self.cur_apply.as_ref().unwrap().dst.clone();
                emit_symlink(&mut self.out(), &target, &dst);
            }
            "request_open_src" => {
                let item = self.files.pop_front().unwrap();
                let src = item.src.clone();
                self.cur_apply = Some(item);
                self.out().text(OPEN_READ, &src);
            }
            "request_temp" => {
                let h = proto::handle_from(event.data).unwrap_or(0);
                self.read_handle = Some(h);
                self.copy_eof = false;
                let item = self.cur_apply.as_ref().unwrap();
                let mode = if item.mode != 0 { item.mode } else { 0o644 };
                let parent = String::from(parent_dir(&item.dst));
                emit_temp_create(&mut self.out(), mode, &parent);
            }
            "fail_temp" => {
                let dst = self.cur_apply.as_ref().map(|i| i.dst.clone()).unwrap_or_default();
                self.fail(&concat(&["cannot create regular file '", &dst, "': ", &err_msg(event.data, 0)]));
                if let Some(h) = self.read_handle.take() { emit_u32(&mut self.out(), CLOSE_FILE, h); }
            }
            "temp_created" => {
                let th = proto::handle_from(event.data).unwrap_or(0);
                self.temp_handle = Some(th);
                let rh = self.read_handle.unwrap();
                emit_u32(&mut self.out(), READ_FILE, rh);
            }
            "ingest_chunk" => {
                if event.data.is_empty() {
                    self.copy_eof = true;
                } else {
                    self.pending_chunk.clear();
                    self.pending_chunk.extend_from_slice(event.data);
                }
            }
            "request_write_temp" => {
                let th = self.temp_handle.unwrap();
                let chunk = core::mem::take(&mut self.pending_chunk);
                emit_write_file(&mut self.out(), th, &chunk);
            }
            "request_read_src" => {
                let rh = self.read_handle.unwrap();
                emit_u32(&mut self.out(), READ_FILE, rh);
            }
            "request_close_src" => {
                if let Some(rh) = self.read_handle.take() { emit_u32(&mut self.out(), CLOSE_FILE, rh); }
            }
            "request_commit_temp" => {
                let th = self.temp_handle.take().unwrap();
                let item = self.cur_apply.as_ref().unwrap().clone();
                let mut src_pre = if self.follow_links || self.follow_cli { 2 } else { 1 };
                if self.no_clobber { src_pre |= COMMIT_NO_REPLACE; }
                emit_commit_temp(&mut self.out(), th, src_pre, item.kind, item.size, item.mtime, &item.dst, &item.src);
            }
            "record_commit" => {
                self.need_set_meta = false;
                match event.data.first() {
                    Some(1) => self.conflict = Some(err_msg(event.data, 1)),
                    Some(2) => {
                        let dst = self.cur_apply.as_ref().unwrap().dst.clone();
                        self.fail(&concat(&["cannot create regular file '", &dst, "': ", &err_msg(event.data, 1)]));
                    }
                    Some(4) => {}
                    _ => {
                        if self.verbose {
                            if let Some(item) = &self.cur_apply {
                                let line = concat(&["'", &item.src, "' -> '", &item.dst, "'\n"]);
                                self.out().text(STDOUT, &line);
                            }
                        }
                        if self.preserve { self.need_set_meta = true; }
                    }
                }
            }
            "refuse" => {
                let src = self.cur_apply.as_ref().map(|i| i.src.as_str()).unwrap_or("");
                let why = self.conflict.clone().unwrap_or_default();
                self.fail(&concat(&["refusing to copy '", src, "': ", &why]));
                self.out().exit(1);
            }
            "request_set_meta" => {
                self.need_set_meta = false;
                let item = self.cur_apply.as_ref().unwrap().clone();
                emit_set_meta(&mut self.out(), META_MODE | META_ATIME | META_MTIME, item.mode, item.atime, item.mtime, &item.dst);
            }
            "apply_ok" => {
                if self.verbose {
                    if let Some(item) = &self.cur_apply {
                        let line = concat(&["'", &item.src, "' -> '", &item.dst, "'\n"]);
                        self.out().text(STDOUT, &line);
                    }
                }
            }
            "fail_apply" => {
                let dst = self.cur_apply.as_ref().map(|i| i.dst.clone()).unwrap_or_default();
                self.fail(&concat(&["cannot create '", &dst, "': ", &err_msg(event.data, 0)]));
            }
            "finish" => {
                let code = self.failed as u8;
                self.out().exit(code);
            }
            _ => unreachable!(),
        }
    }
}
