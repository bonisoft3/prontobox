//! mv [-f] [-n|--dry-run] [--no-clobber] [-u] [-v] [-t DIR] [-T] SRC... DST:
//! rename with source precondition, falling back to copy-then-unlink on EXDEV.
use crate::common::{
    base_name, emit_commit_temp, emit_mkdir, emit_rename_flags, emit_symlink, emit_temp_create,
    emit_u32, emit_unlink, emit_write_file, err_msg, join_path, parent_dir, trim_trailing_slashes,
};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, Out, CLOSE_FILE, COMMIT_NO_REPLACE, DIR, LIST, OPEN_READ, READLINK, READ_FILE,
    STAT, STDERR, STDOUT, SYMLINK_KIND,
};

#[derive(Clone)]
struct Item {
    src: String,
    dst: String,
    kind: u8,
    mode: u32,
    size: u64,
    mtime: u64,
}

#[derive(Clone)]
struct ListTask {
    src_dir: String,
    dst_dir: String,
}

pub struct Mv {
    dry_run: bool,
    no_clobber: bool,
    update: bool,
    verbose: bool,
    no_target_dir: bool,
    target_dir: Option<String>,
    operands: Vec<String>,
    dst_arg: String,
    dst_kind: Option<u8>,
    dst_mtime: Option<u64>,
    stating_dst: bool,
    stat_queue: VecDeque<String>,
    observed_roots: Vec<Item>,
    dst_checks: VecDeque<Item>,
    cur_dst_check: Option<Item>,
    planned: bool,
    renames: VecDeque<Item>,
    list_queue: VecDeque<ListTask>,
    mkdirs: VecDeque<Item>,
    symlinks: VecDeque<Item>,
    files: VecDeque<Item>,
    unlink_plan: Vec<Item>,
    unlink_sorted: bool,
    cur_src: String,
    cur_item: Option<Item>,
    cur_list: Option<ListTask>,
    read_handle: Option<u32>,
    temp_handle: Option<u32>,
    copy_eof: bool,
    pending_chunk: Vec<u8>,
    conflict: Option<String>,
    failed: bool,
    rows: Vec<u8>,
}

impl Default for Mv {
    fn default() -> Self {
        Self {
            dry_run: false,
            no_clobber: false,
            update: false,
            verbose: false,
            no_target_dir: false,
            target_dir: None,
            operands: Vec::new(),
            dst_arg: String::new(),
            dst_kind: None,
            dst_mtime: None,
            stating_dst: false,
            stat_queue: VecDeque::new(),
            observed_roots: Vec::new(),
            dst_checks: VecDeque::new(),
            cur_dst_check: None,
            planned: false,
            renames: VecDeque::new(),
            list_queue: VecDeque::new(),
            mkdirs: VecDeque::new(),
            symlinks: VecDeque::new(),
            files: VecDeque::new(),
            unlink_plan: Vec::new(),
            unlink_sorted: false,
            cur_src: String::new(),
            cur_item: None,
            cur_list: None,
            read_handle: None,
            temp_handle: None,
            copy_eof: false,
            pending_chunk: Vec::new(),
            conflict: None,
            failed: false,
            rows: Vec::new(),
        }
    }
}

const NAMES: &[&str] = &[
    "to_stat", "unplanned", "dry_run", "to_rename", "to_list", "to_mkdir", "to_readlink",
    "to_copy_file", "to_unlink", "conflicted", "copy_eof",
    "read_args", "request_stat", "plan", "print_plan", "request_rename", "request_list",
    "request_mkdir", "request_readlink", "request_open_src", "request_unlink", "finish",
    "observe_stat", "observe_stat_err", "record_rename", "refuse", "observe_listing",
    "apply_ok", "request_symlink", "request_temp", "temp_created", "ingest_chunk",
    "request_close_src", "request_write_temp", "request_read_src", "request_commit_temp",
    "record_commit", "record_unlink",
];

impl Mv {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["mv: ", msg, "\n"]));
        self.failed = true;
    }

    fn fail_cli(&mut self, msg: String) {
        self.out().text(STDERR, &msg);
        self.failed = true;
        self.planned = true;
    }

    fn enqueue_exdev_item(&mut self, item: Item) {
        self.unlink_plan.push(item.clone());
        self.unlink_sorted = false;
        if item.kind == DIR {
            self.mkdirs.push_back(item.clone());
            self.list_queue.push_back(ListTask { src_dir: item.src, dst_dir: item.dst });
        } else if item.kind == SYMLINK_KIND {
            self.symlinks.push_back(item);
        } else {
            self.files.push_back(item);
        }
    }
}

impl Rules for Mv {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_stat" => self.stating_dst || !self.stat_queue.is_empty() || (self.planned && !self.dst_checks.is_empty()),
            "unplanned" => !self.planned,
            "dry_run" => self.dry_run,
            "to_rename" => !self.renames.is_empty(),
            "to_list" => !self.failed && !self.list_queue.is_empty(),
            "to_mkdir" => !self.failed && !self.mkdirs.is_empty(),
            "to_readlink" => !self.failed && !self.symlinks.is_empty(),
            "to_copy_file" => !self.failed && !self.files.is_empty(),
            "to_unlink" => !self.failed && !self.unlink_plan.is_empty(),
            "conflicted" => self.conflict.is_some(),
            "copy_eof" => self.copy_eof,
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
                        self.out().text(STDOUT, &help::full_help("mv").unwrap_or_default());
                        self.planned = true;
                        return;
                    } else if !literal && a == "--dry-run" {
                        self.dry_run = true;
                    } else if !literal && a == "--force" {
                        // rename overwrites unconditionally by default.
                    } else if !literal && a == "--no-clobber" {
                        self.no_clobber = true;
                    } else if !literal && a == "--update" {
                        self.update = true;
                    } else if !literal && a == "--verbose" {
                        self.verbose = true;
                    } else if !literal && a == "--no-target-directory" {
                        self.no_target_dir = true;
                    } else if !literal && (a == "--target-directory" || a.starts_with("--target-directory=")) {
                        let v = if let Some(rest) = a.strip_prefix("--target-directory=") {
                            rest
                        } else if i + 1 < args.len() {
                            i += 1;
                            args[i].as_str()
                        } else {
                            self.fail_cli(help::missing_arg("mv", "--target-directory"));
                            return;
                        };
                        self.target_dir = Some(String::from(trim_trailing_slashes(v)));
                    } else if !literal && a.starts_with("--") {
                        self.fail_cli(help::invalid_opt("mv", a));
                        return;
                    } else if !literal && a.starts_with('-') && a.len() > 1 {
                        let chars: Vec<char> = a[1..].chars().collect();
                        let mut k = 0;
                        while k < chars.len() {
                            match chars[k] {
                                'f' => {}
                                'n' => self.dry_run = true,
                                'u' => self.update = true,
                                'v' => self.verbose = true,
                                'T' => self.no_target_dir = true,
                                't' => {
                                    let rest: String = chars[k + 1..].iter().collect();
                                    let val = if !rest.is_empty() {
                                        rest
                                    } else if i + 1 < args.len() {
                                        i += 1;
                                        args[i].clone()
                                    } else {
                                        self.fail_cli(help::missing_arg("mv", "-t"));
                                        return;
                                    };
                                    self.target_dir = Some(String::from(trim_trailing_slashes(&val)));
                                    break;
                                }
                                c => {
                                    self.fail_cli(help::invalid_short("mv", c));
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
                        self.fail_cli(help::try_help("mv", "cannot combine --target-directory (-t) and --no-target-directory (-T)"));
                        return;
                    }
                    if paths.is_empty() {
                        self.fail_cli(help::missing_operand("mv"));
                        return;
                    }
                    self.dst_arg = td.clone();
                } else {
                    if paths.len() < 2 {
                        self.fail_cli(help::missing_operand("mv"));
                        return;
                    }
                    self.dst_arg = String::from(trim_trailing_slashes(&paths.pop().unwrap()));
                }
                if self.no_target_dir && paths.len() > 1 {
                    self.fail_cli(help::try_help("mv", "extra operand with -T"));
                    return;
                }
                self.operands = paths.into_iter().map(|p| String::from(trim_trailing_slashes(&p))).collect();
                self.stating_dst = true;
                self.stat_queue = self.operands.iter().cloned().collect();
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
                    let item = self.dst_checks.pop_front().unwrap();
                    let p = item.dst.clone();
                    self.cur_dst_check = Some(item);
                    self.out().text(STAT, &p);
                }
            }
            "observe_stat" => {
                let e = proto::entries(event.data).into_iter().next().unwrap();
                if self.stating_dst {
                    self.stating_dst = false;
                    self.dst_kind = Some(e.kind);
                    self.dst_mtime = Some(e.mtime);
                } else if let Some(item) = self.cur_dst_check.take() {
                    if self.no_clobber {
                        return;
                    }
                    if self.update && item.mtime <= e.mtime {
                        return;
                    }
                    self.renames.push_back(item);
                } else {
                    self.observed_roots.push(Item {
                        src: self.cur_src.clone(),
                        dst: String::new(),
                        kind: e.kind,
                        mode: e.mode,
                        size: e.size,
                        mtime: e.mtime,
                    });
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
                } else if let Some(item) = self.cur_dst_check.take() {
                    let msg = err_msg(event.data, 0);
                    if msg == "outside the working directory" {
                        self.fail(&concat(&["cannot stat '", &item.dst, "': ", &msg]));
                    } else {
                        self.renames.push_back(item);
                    }
                } else {
                    self.fail(&concat(&["cannot stat '", &self.cur_src, "': ", &err_msg(event.data, 0)]));
                }
            }
            "plan" => {
                self.planned = true;
                if (self.target_dir.is_some() || self.operands.len() > 1) && self.dst_kind != Some(DIR) {
                    self.fail(&concat(&["target '", &self.dst_arg, "' is not a directory"]));
                    return;
                }
                let roots = core::mem::take(&mut self.observed_roots);
                for mut item in roots {
                    item.dst = if !self.no_target_dir && (self.target_dir.is_some() || self.operands.len() > 1 || self.dst_kind == Some(DIR)) {
                        join_path(&self.dst_arg, base_name(&item.src))
                    } else {
                        self.dst_arg.clone()
                    };
                    if self.no_clobber || self.update {
                        self.dst_checks.push_back(item);
                    } else {
                        self.renames.push_back(item);
                    }
                }
            }
            "print_plan" => {
                let mut out = String::new();
                for r in &self.renames {
                    out.push_str(&concat(&["rename ", &r.src, " -> ", &r.dst, "\n"]));
                }
                if !out.is_empty() { self.out().text(STDOUT, &out); }
                let code = self.failed as u8;
                self.out().exit(code);
            }
            "request_rename" => {
                let item = self.renames.pop_front().unwrap();
                let (kind, size, mtime, src, dst) = (item.kind, item.size, item.mtime, item.src.clone(), item.dst.clone());
                self.cur_item = Some(item);
                let flags = 1 | if self.no_clobber { COMMIT_NO_REPLACE } else { 0 };
                emit_rename_flags(&mut self.out(), flags, kind, size, mtime, &src, &dst);
            }
            "record_rename" => {
                let item = self.cur_item.take().unwrap();
                match event.data.first() {
                    Some(1) => {
                        self.cur_item = Some(item);
                        self.conflict = Some(err_msg(event.data, 1));
                    }
                    Some(3) => self.enqueue_exdev_item(item),
                    Some(4) => {}
                    Some(2) => self.fail(&concat(&["cannot move '", &item.src, "' to '", &item.dst, "': ", &err_msg(event.data, 1)])),
                    _ => {
                        if self.verbose {
                            let line = concat(&["renamed '", &item.src, "' -> '", &item.dst, "'\n"]);
                            self.out().text(STDOUT, &line);
                        }
                    }
                }
            }
            "refuse" => {
                let src = self.cur_item.as_ref().map(|i| i.src.as_str()).unwrap_or("");
                let why = self.conflict.clone().unwrap_or_default();
                self.fail(&concat(&["refusing to move '", src, "': ", &why]));
                self.out().exit(1);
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
                    let src = join_path(&task.src_dir, &e.name);
                    let dst = join_path(&task.dst_dir, &e.name);
                    self.enqueue_exdev_item(Item {
                        src, dst, kind: e.kind, mode: e.mode, size: e.size, mtime: e.mtime,
                    });
                }
            }
            "request_mkdir" => {
                let item = self.mkdirs.pop_front().unwrap();
                let mode = if item.mode != 0 { item.mode } else { 0o755 };
                let dst = item.dst.clone();
                self.cur_item = Some(item);
                emit_mkdir(&mut self.out(), mode, &dst);
            }
            "request_readlink" => {
                let item = self.symlinks.pop_front().unwrap();
                let src = item.src.clone();
                self.cur_item = Some(item);
                self.out().text(READLINK, &src);
            }
            "request_symlink" => {
                let target = String::from_utf8_lossy(&event.data[1..]).into_owned();
                let dst = self.cur_item.as_ref().unwrap().dst.clone();
                emit_symlink(&mut self.out(), &target, &dst);
            }
            "apply_ok" => {}
            "request_open_src" => {
                let item = self.files.pop_front().unwrap();
                let src = item.src.clone();
                self.cur_item = Some(item);
                self.out().text(OPEN_READ, &src);
            }
            "request_temp" => {
                let h = proto::handle_from(event.data).unwrap_or(0);
                self.read_handle = Some(h);
                self.copy_eof = false;
                let item = self.cur_item.as_ref().unwrap();
                let mode = if item.mode != 0 { item.mode } else { 0o644 };
                let parent = String::from(parent_dir(&item.dst));
                emit_temp_create(&mut self.out(), mode, &parent);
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
                let item = self.cur_item.as_ref().unwrap().clone();
                let flags = 1 | if self.no_clobber { COMMIT_NO_REPLACE } else { 0 };
                emit_commit_temp(&mut self.out(), th, flags, item.kind, item.size, item.mtime, &item.dst, &item.src);
            }
            "record_commit" => {
                match event.data.first() {
                    Some(0) => {}
                    Some(4) => {
                        if let Some(item) = &self.cur_item {
                            let src = item.src.as_str();
                            self.unlink_plan.retain(|u| u.src != src && !src.starts_with(&concat(&[&u.src, "/"])));
                        }
                    }
                    _ => {
                        let src = self.cur_item.as_ref().unwrap().src.clone();
                        self.fail(&concat(&["cannot copy '", &src, "': ", &err_msg(event.data, 1)]));
                    }
                }
            }
            "request_unlink" => {
                if !self.unlink_sorted {
                    self.unlink_plan.sort_by(|a, b| a.src.len().cmp(&b.src.len()));
                    self.unlink_sorted = true;
                }
                let item = self.unlink_plan.pop().unwrap();
                let (kind, size, mtime, src) = (
                    item.kind,
                    if item.kind == DIR { 0 } else { item.size },
                    if item.kind == DIR { 0 } else { item.mtime },
                    item.src.clone(),
                );
                self.cur_item = Some(item);
                emit_unlink(&mut self.out(), kind, size, mtime, &src);
            }
            "record_unlink" => {
                if event.data.first() != Some(&0) {
                    let src = self.cur_item.as_ref().map(|i| i.src.clone()).unwrap_or_default();
                    self.fail(&concat(&["cannot remove '", &src, "': ", &err_msg(event.data, 1)]));
                } else if self.verbose {
                    if let Some(item) = &self.cur_item {
                        if item.kind != DIR {
                            let line = concat(&["renamed '", &item.src, "' -> '", &item.dst, "'\n"]);
                            self.out().text(STDOUT, &line);
                        }
                    }
                }
            }
            "finish" => {
                let code = self.failed as u8;
                self.out().exit(code);
            }
            _ => unreachable!(),
        }
    }
}
