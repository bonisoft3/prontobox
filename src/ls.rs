//! ls [OPTION]... [PATH...]: list directory contents and file metadata.
use crate::common::{
    err_msg, format_human_size, format_mode, format_utc_timestamp, join_path, pad_left_space,
    trim_trailing_slashes,
};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, decimal, Out, DIR, LIST, MKFIFO, READLINK, STAT, STAT_FOLLOW, STDERR, STDOUT,
    SYMLINK_KIND,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum DotMode {
    Normal,
    AlmostAll,
    All,
}

impl Default for DotMode {
    fn default() -> Self { Self::Normal }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortBy {
    Name,
    Size,
    Time,
    Ext,
    Unsorted,
}

impl Default for SortBy {
    fn default() -> Self { Self::Name }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TimeField {
    Mtime,
    Atime,
    Ctime,
}

impl Default for TimeField {
    fn default() -> Self { Self::Mtime }
}

#[derive(Clone)]
struct LsEntry {
    name: String,
    full_path: String,
    entry: proto::Entry,
    link_target: Option<String>,
}

struct Section {
    header: Option<String>,
    items: Vec<LsEntry>,
}

#[derive(Default)]
pub struct Ls {
    dots: DotMode,
    long: bool,
    hide_owner: bool,
    hide_group: bool,
    numeric_ids: bool,
    human: bool,
    full_time: bool,
    inode: bool,
    classify: bool,
    slash_dirs: bool,
    quote_names: bool,
    dir_only: bool,
    dereference: bool,
    reverse: bool,
    sort_by: SortBy,
    time_field: TimeField,
    recursive: bool,
    multi: bool,
    stat_queue: VecDeque<String>,
    list_queue: VecDeque<(String, proto::Entry)>,
    readlink_queue: VecDeque<(usize, usize, String)>,
    file_items: Vec<LsEntry>,
    sections: Vec<Section>,
    printed_any: bool,
    current: String,
    current_dir: Option<(String, proto::Entry)>,
    current_link: Option<(usize, usize)>,
    ready_to_print: bool,
    failed: bool,
    rows: Vec<u8>,
}

const NAMES: &[&str] = &[
    "to_stat", "to_list", "to_readlink", "to_print",
    "read_args", "request_stat", "request_list", "request_readlink", "print_section", "finish",
    "observe_stat", "fail_stat", "observe_list", "fail_list", "record_link",
];

fn ext_key(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 => &name[i + 1..],
        _ => "",
    }
}

impl Ls {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["ls: ", msg, "\n"]));
        self.failed = true;
    }

    fn time_val(&self, e: &proto::Entry) -> u64 {
        match self.time_field {
            TimeField::Mtime => e.mtime,
            TimeField::Atime => e.atime,
            TimeField::Ctime => e.ctime,
        }
    }

    fn sort_items(&self, items: &mut [LsEntry]) {
        if self.sort_by == SortBy::Unsorted {
            if self.reverse { items.reverse(); }
            return;
        }
        items.sort_by(|a, b| {
            let ord = match self.sort_by {
                SortBy::Size => b.entry.size.cmp(&a.entry.size).then_with(|| a.name.cmp(&b.name)),
                SortBy::Time => self.time_val(&b.entry).cmp(&self.time_val(&a.entry)).then_with(|| a.name.cmp(&b.name)),
                SortBy::Ext => ext_key(&a.name).cmp(ext_key(&b.name)).then_with(|| a.name.cmp(&b.name)),
                SortBy::Name | SortBy::Unsorted => a.name.cmp(&b.name),
            };
            if self.reverse { ord.reverse() } else { ord }
        });
    }

    fn indicator(&self, e: &proto::Entry) -> &'static str {
        if self.classify {
            if e.kind == DIR {
                "/"
            } else if e.kind == SYMLINK_KIND {
                "@"
            } else if (e.mode & 0o111) != 0 {
                "*"
            } else if e.kind == MKFIFO {
                "|"
            } else {
                ""
            }
        } else if self.slash_dirs && e.kind == DIR {
            "/"
        } else {
            ""
        }
    }

    fn display_name(&self, item: &LsEntry, include_indicator: bool) -> String {
        let mut s = if self.quote_names {
            let mut q = String::with_capacity(item.name.len() + 2);
            q.push('"');
            for c in item.name.chars() {
                if c == '"' || c == '\\' { q.push('\\'); }
                q.push(c);
            }
            q.push('"');
            q
        } else {
            item.name.clone()
        };
        if include_indicator {
            s.push_str(self.indicator(&item.entry));
        }
        s
    }

    fn format_size(&self, size: u64) -> String {
        if self.human {
            format_human_size(size, false)
        } else {
            decimal(size)
        }
    }

    fn format_long_line(&self, item: &LsEntry, ino_w: usize, nlink_w: usize, size_w: usize) -> String {
        let mut prefix = String::new();
        if self.inode {
            prefix.push_str(&pad_left_space(&decimal(item.entry.ino), ino_w));
            prefix.push(' ');
        }
        let mode = format_mode(item.entry.kind, item.entry.mode);
        let nlink = pad_left_space(&decimal(item.entry.nlink), nlink_w);
        let size = pad_left_space(&self.format_size(item.entry.size), size_w);
        let ts = format_utc_timestamp(self.time_val(&item.entry));
        let mut line = concat(&[&prefix, &mode, " ", &nlink]);
        if !self.hide_owner {
            let _ = self.numeric_ids;
            line.push(' ');
            line.push_str(&decimal(item.entry.uid as u64));
        }
        if !self.hide_group {
            line.push(' ');
            line.push_str(&decimal(item.entry.gid as u64));
        }
        line.push(' ');
        line.push_str(&size);
        line.push(' ');
        line.push_str(&ts);
        if self.full_time {
            let ns = self.time_val(&item.entry) % 1_000_000_000;
            line.push('.');
            let ns_s = decimal(ns);
            for _ in ns_s.len()..9 { line.push('0'); }
            line.push_str(&ns_s);
            line.push_str(" +0000");
        }
        line.push(' ');
        if let Some(t) = &item.link_target {
            line.push_str(&self.display_name(item, false));
            line.push_str(" -> ");
            line.push_str(t);
        } else {
            line.push_str(&self.display_name(item, true));
        }
        line.push('\n');
        line
    }

    fn emit_items(&mut self, header: Option<&str>, items: &mut [LsEntry]) {
        self.sort_items(items);
        let mut out = String::new();
        if self.printed_any { out.push('\n'); }
        if let Some(h) = header {
            out.push_str(h);
            out.push_str(":\n");
        }
        if self.long {
            let ino_w = if self.inode { items.iter().map(|i| decimal(i.entry.ino).len()).max().unwrap_or(1) } else { 0 };
            let nlink_w = items.iter().map(|i| decimal(i.entry.nlink).len()).max().unwrap_or(1);
            let size_w = items.iter().map(|i| self.format_size(i.entry.size).len()).max().unwrap_or(1);
            for item in items.iter() {
                out.push_str(&self.format_long_line(item, ino_w, nlink_w, size_w));
            }
        } else {
            let ino_w = if self.inode { items.iter().map(|i| decimal(i.entry.ino).len()).max().unwrap_or(1) } else { 0 };
            for item in items.iter() {
                if self.inode {
                    out.push_str(&pad_left_space(&decimal(item.entry.ino), ino_w));
                    out.push(' ');
                }
                out.push_str(&self.display_name(item, true));
                out.push('\n');
            }
        }
        self.printed_any = true;
        if !out.is_empty() { self.out().text(STDOUT, &out); }
    }

    fn queue_readlinks_for(&mut self, sec_idx: usize, items: &[LsEntry]) {
        if !self.long { return }
        for (idx, item) in items.iter().enumerate() {
            if item.entry.kind == SYMLINK_KIND {
                self.readlink_queue.push_back((sec_idx, idx, item.full_path.clone()));
            }
        }
    }
}

impl Rules for Ls {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_stat" => !self.stat_queue.is_empty(),
            "to_list" => !self.list_queue.is_empty(),
            "to_readlink" => !self.readlink_queue.is_empty(),
            "to_print" => !self.ready_to_print && (!self.file_items.is_empty() || !self.sections.is_empty()),
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                let mut paths = Vec::new();
                let mut literal = false;
                for a in proto::args(event.data) {
                    if !literal && a == "--" {
                        literal = true;
                    } else if !literal && a == "--help" {
                        self.out().text(STDOUT, &help::full_help("ls").unwrap_or_default());
                        self.ready_to_print = true;
                        return;
                    } else if !literal && a == "--all" {
                        self.dots = DotMode::All;
                    } else if !literal && a == "--almost-all" {
                        self.dots = DotMode::AlmostAll;
                    } else if !literal && a == "--directory" {
                        self.dir_only = true;
                    } else if !literal && a == "--reverse" {
                        self.reverse = true;
                    } else if !literal && a == "--recursive" {
                        self.recursive = true;
                    } else if !literal && a == "--human-readable" {
                        self.human = true;
                    } else if !literal && a == "--classify" {
                        self.classify = true;
                    } else if !literal && a == "--inode" {
                        self.inode = true;
                    } else if !literal && a == "--numeric-uid-gid" {
                        self.long = true;
                        self.numeric_ids = true;
                    } else if !literal && a == "--dereference" {
                        self.dereference = true;
                    } else if !literal && a == "--quote-name" {
                        self.quote_names = true;
                    } else if !literal && a == "--full-time" {
                        self.long = true;
                        self.full_time = true;
                    } else if !literal && a.starts_with("--") {
                        self.out().text(STDERR, &help::invalid_opt("ls", &a));
                        self.failed = true;
                        return;
                    } else if !literal && a.starts_with('-') && a.len() > 1 {
                        for c in a[1..].chars() {
                            match c {
                                'a' => self.dots = DotMode::All,
                                'A' => self.dots = DotMode::AlmostAll,
                                'l' => self.long = true,
                                '1' => self.long = false,
                                'd' => self.dir_only = true,
                                'r' => self.reverse = true,
                                'S' => self.sort_by = SortBy::Size,
                                't' => self.sort_by = SortBy::Time,
                                'X' => self.sort_by = SortBy::Ext,
                                'U' => self.sort_by = SortBy::Unsorted,
                                'f' => {
                                    self.sort_by = SortBy::Unsorted;
                                    self.dots = DotMode::All;
                                    self.long = false;
                                }
                                'R' => self.recursive = true,
                                'h' => self.human = true,
                                'F' => self.classify = true,
                                'p' => self.slash_dirs = true,
                                'i' => self.inode = true,
                                'n' => {
                                    self.long = true;
                                    self.numeric_ids = true;
                                }
                                'L' => self.dereference = true,
                                'g' => {
                                    self.long = true;
                                    self.hide_owner = true;
                                }
                                'o' => {
                                    self.long = true;
                                    self.hide_group = true;
                                }
                                'u' => self.time_field = TimeField::Atime,
                                'c' => self.time_field = TimeField::Ctime,
                                'Q' => self.quote_names = true,
                                _ => {
                                    self.out().text(STDERR, &help::invalid_short("ls", c));
                                    self.failed = true;
                                    return;
                                }
                            }
                        }
                    } else {
                        paths.push(String::from(trim_trailing_slashes(&a)));
                    }
                }
                if paths.is_empty() { paths.push(String::from(".")); }
                self.multi = paths.len() > 1;
                self.stat_queue = paths.into();
            }
            "request_stat" => {
                self.current = self.stat_queue.pop_front().unwrap_or_default();
                let p = self.current.clone();
                let op = if self.dereference { STAT_FOLLOW } else { STAT };
                self.out().text(op, &p);
            }
            "observe_stat" => {
                let e = proto::entries(event.data).into_iter().next().unwrap();
                let p = self.current.clone();
                if e.kind == DIR && !self.dir_only {
                    self.list_queue.push_back((p, e));
                } else {
                    self.file_items.push(LsEntry { name: p.clone(), full_path: p, entry: e, link_target: None });
                    let idx = self.file_items.len() - 1;
                    if self.long && self.file_items[idx].entry.kind == SYMLINK_KIND {
                        self.readlink_queue.push_back((usize::MAX, idx, self.file_items[idx].full_path.clone()));
                    }
                }
            }
            "fail_stat" => {
                let cur = self.current.clone();
                self.fail(&concat(&["cannot access '", &cur, "': ", &err_msg(event.data, 0)]));
            }
            "request_list" => {
                let (dir, e) = self.list_queue.pop_front().unwrap();
                self.current_dir = Some((dir.clone(), e));
                self.out().text(LIST, &dir);
            }
            "observe_list" => {
                let (dir, dir_entry) = self.current_dir.take().unwrap();
                let mut items = Vec::new();
                if self.dots == DotMode::All {
                    let mut dot = dir_entry.clone();
                    dot.name = String::from(".");
                    items.push(LsEntry { name: String::from("."), full_path: dir.clone(), entry: dot, link_target: None });
                    let mut dotdot = dir_entry;
                    dotdot.name = String::from("..");
                    items.push(LsEntry { name: String::from(".."), full_path: dir.clone(), entry: dotdot, link_target: None });
                }
                let mut subdirs = Vec::new();
                for e in proto::entries(event.data) {
                    if e.name.starts_with('.') && self.dots == DotMode::Normal { continue }
                    let full = join_path(&dir, &e.name);
                    if self.recursive && e.kind == DIR {
                        subdirs.push((full.clone(), e.clone()));
                    }
                    items.push(LsEntry { name: e.name.clone(), full_path: full, entry: e, link_target: None });
                }
                subdirs.sort_by(|a, b| a.0.cmp(&b.0));
                for sd in subdirs.into_iter().rev() { self.list_queue.push_front(sd); }
                let header = if self.multi || self.recursive || !self.file_items.is_empty() { Some(dir) } else { None };
                let sec_idx = self.sections.len();
                self.queue_readlinks_for(sec_idx, &items);
                self.sections.push(Section { header, items });
            }
            "fail_list" => {
                let (dir, _) = self.current_dir.take().unwrap();
                self.fail(&concat(&["cannot open directory '", &dir, "': ", &err_msg(event.data, 0)]));
            }
            "request_readlink" => {
                let (sec_idx, item_idx, path) = self.readlink_queue.pop_front().unwrap();
                self.current_link = Some((sec_idx, item_idx));
                self.out().text(READLINK, &path);
            }
            "record_link" => {
                let target = if event.data.len() > 1 {
                    String::from_utf8_lossy(&event.data[1..]).into_owned()
                } else {
                    String::new()
                };
                let (sec_idx, item_idx) = self.current_link.take().unwrap();
                if sec_idx == usize::MAX {
                    self.file_items[item_idx].link_target = Some(target);
                } else {
                    self.sections[sec_idx].items[item_idx].link_target = Some(target);
                }
            }
            "print_section" => {
                self.ready_to_print = true;
                if !self.file_items.is_empty() {
                    let mut files = core::mem::take(&mut self.file_items);
                    self.emit_items(None, &mut files);
                }
                let sections = core::mem::take(&mut self.sections);
                for mut sec in sections {
                    self.emit_items(sec.header.as_deref(), &mut sec.items);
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
