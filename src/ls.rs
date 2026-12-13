//! ls [OPTION]... [PATH...]: list directory contents and file metadata. The
//! rules record each entry as `context`, formatted where only they can format
//! it; the order and the column widths are the `listing` duckstream's, which
//! they print from.
use crate::common::{
    err_msg, format_human_size, format_mode, format_utc_timestamp, join_path, pad_left_space,
    trim_trailing_slashes,
};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, decimal, Delta, Out, Value, CONTEXT, DIR, LIST, MKFIFO, READLINK, STAT, STAT_FOLLOW, STDERR, STDOUT,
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

/// A `Line` of the `listing` sink: an entry, or at rank 0 its section's header.
struct Line {
    section: i64,
    rank: i64,
    name: String,
    kind: u8,
    mode: u32,
    nlink: u64,
    uid: u64,
    gid: u64,
    size_text: String,
    time: u64,
    ino: u64,
    link: Option<String>,
    ino_w: usize,
    nlink_w: usize,
    size_w: usize,
}

impl Line {
    fn of(row: &[Value]) -> Option<Self> {
        let int = |i: usize| row[i].int().unwrap_or(0);
        Some(Line {
            section: row[0].int()?,
            rank: row[1].int()?,
            name: String::from(row[2].text()?),
            kind: int(3) as u8,
            mode: int(4) as u32,
            nlink: int(5) as u64,
            uid: int(6) as u64,
            gid: int(7) as u64,
            size_text: String::from(row[8].text().unwrap_or("")),
            time: int(9) as u64,
            ino: int(10) as u64,
            link: row[11].text().map(String::from),
            ino_w: int(12) as usize,
            nlink_w: int(13) as usize,
            size_w: int(14) as usize,
        })
    }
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
    readlink_queue: VecDeque<(i64, String)>,
    // The next entry's place in listing order, and the last section opened.
    seq: i64,
    section: i64,
    has_files: bool,
    current: String,
    current_dir: Option<(String, proto::Entry)>,
    current_link: i64,
    ready_to_print: bool,
    failed: bool,
    rows: Vec<u8>,
}

const NAMES: &[&str] = &[
    "to_stat", "to_list", "to_readlink", "to_print",
    "read_args", "request_stat", "request_list", "request_readlink", "print_listing", "finish",
    "observe_stat", "fail_stat", "observe_list", "fail_list", "record_link",
];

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

    /// One entry of `section` as `record` keeps it, its symlink's target
    /// asked for when -l shows it.
    fn record(&mut self, section: i64, name: &str, full_path: &str, e: &proto::Entry) -> Vec<u8> {
        if self.long && e.kind == SYMLINK_KIND {
            self.readlink_queue.push_back((self.seq, String::from(full_path)));
        }
        let size_text = if self.human { format_human_size(e.size, false) } else { decimal(e.size) };
        let row = proto::record(&[
            ("seq", Value::Int(self.seq)),
            ("section", Value::Int(section)),
            ("name", Value::Text(String::from(name))),
            ("header", Value::Null),
            ("kind", Value::Int(e.kind.into())),
            ("mode", Value::Int(e.mode.into())),
            ("nlink", Value::Int(e.nlink as i64)),
            ("uid", Value::Int(e.uid.into())),
            ("gid", Value::Int(e.gid.into())),
            ("ino", Value::Int(e.ino as i64)),
            ("size", Value::Int(e.size as i64)),
            ("size_text", Value::Text(size_text)),
            ("time", Value::Int(self.time_val(e) as i64)),
        ]);
        self.seq += 1;
        row
    }

    /// A section's header, as a record naming no entry.
    fn heading(section: i64, header: &str) -> Vec<u8> {
        proto::record(&[
            ("seq", Value::Null),
            ("section", Value::Int(section)),
            ("name", Value::Null),
            ("header", Value::Text(String::from(header))),
            ("kind", Value::Null),
            ("mode", Value::Null),
            ("nlink", Value::Null),
            ("uid", Value::Null),
            ("gid", Value::Null),
            ("ino", Value::Null),
            ("size", Value::Null),
            ("size_text", Value::Null),
            ("time", Value::Null),
        ])
    }

    fn indicator(&self, l: &Line) -> &'static str {
        if self.classify {
            if l.kind == DIR {
                "/"
            } else if l.kind == SYMLINK_KIND {
                "@"
            } else if (l.mode & 0o111) != 0 {
                "*"
            } else if l.kind == MKFIFO {
                "|"
            } else {
                ""
            }
        } else if self.slash_dirs && l.kind == DIR {
            "/"
        } else {
            ""
        }
    }

    fn display_name(&self, l: &Line, include_indicator: bool) -> String {
        let mut s = if self.quote_names {
            let mut q = String::with_capacity(l.name.len() + 2);
            q.push('"');
            for c in l.name.chars() {
                if c == '"' || c == '\\' { q.push('\\'); }
                q.push(c);
            }
            q.push('"');
            q
        } else {
            l.name.clone()
        };
        if include_indicator {
            s.push_str(self.indicator(l));
        }
        s
    }

    fn format_long_line(&self, l: &Line) -> String {
        let mut prefix = String::new();
        if self.inode {
            prefix.push_str(&pad_left_space(&decimal(l.ino), l.ino_w));
            prefix.push(' ');
        }
        let mode = format_mode(l.kind, l.mode);
        let nlink = pad_left_space(&decimal(l.nlink), l.nlink_w);
        let size = pad_left_space(&l.size_text, l.size_w);
        let ts = format_utc_timestamp(l.time);
        let mut line = concat(&[&prefix, &mode, " ", &nlink]);
        if !self.hide_owner {
            let _ = self.numeric_ids;
            line.push(' ');
            line.push_str(&decimal(l.uid));
        }
        if !self.hide_group {
            line.push(' ');
            line.push_str(&decimal(l.gid));
        }
        line.push(' ');
        line.push_str(&size);
        line.push(' ');
        line.push_str(&ts);
        if self.full_time {
            let ns = l.time % 1_000_000_000;
            line.push('.');
            let ns_s = decimal(ns);
            for _ in ns_s.len()..9 { line.push('0'); }
            line.push_str(&ns_s);
            line.push_str(" +0000");
        }
        line.push(' ');
        if let Some(t) = &l.link {
            line.push_str(&self.display_name(l, false));
            line.push_str(" -> ");
            line.push_str(t);
        } else {
            line.push_str(&self.display_name(l, true));
        }
        line.push('\n');
        line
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
            "to_print" => !self.ready_to_print && (self.has_files || self.section > 0),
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
                let sort = match self.sort_by {
                    SortBy::Name => "name",
                    SortBy::Size => "size",
                    SortBy::Time => "time",
                    SortBy::Ext => "ext",
                    SortBy::Unsorted => "unsorted",
                };
                let row = proto::record(&[("sort", Value::Text(String::from(sort))), ("reverse", Value::Int(self.reverse.into()))]);
                self.out().emit(CONTEXT, &row);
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
                    self.has_files = true;
                    let row = self.record(0, &p, &p, &e);
                    self.out().emit(CONTEXT, &row);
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
                self.section += 1;
                let section = self.section;
                let mut rows = Vec::new();
                if self.multi || self.recursive || self.has_files {
                    rows.push(Self::heading(section, &dir));
                }
                if self.dots == DotMode::All {
                    rows.push(self.record(section, ".", &dir, &dir_entry));
                    rows.push(self.record(section, "..", &dir, &dir_entry));
                }
                let mut subdirs = Vec::new();
                for e in proto::entries(event.data) {
                    if e.name.starts_with('.') && self.dots == DotMode::Normal { continue }
                    let full = join_path(&dir, &e.name);
                    rows.push(self.record(section, &e.name, &full, &e));
                    if self.recursive && e.kind == DIR {
                        subdirs.push((full, e));
                    }
                }
                subdirs.sort_by(|a, b| a.0.cmp(&b.0));
                for sd in subdirs.into_iter().rev() { self.list_queue.push_front(sd); }
                for row in rows { self.out().emit(CONTEXT, &row); }
            }
            "fail_list" => {
                let (dir, _) = self.current_dir.take().unwrap();
                self.fail(&concat(&["cannot open directory '", &dir, "': ", &err_msg(event.data, 0)]));
            }
            "request_readlink" => {
                let (seq, path) = self.readlink_queue.pop_front().unwrap();
                self.current_link = seq;
                self.out().text(READLINK, &path);
            }
            "record_link" => {
                let target = if event.data.len() > 1 {
                    String::from_utf8_lossy(&event.data[1..]).into_owned()
                } else {
                    String::new()
                };
                let row = proto::record(&[("seq", Value::Int(self.current_link)), ("target", Value::Text(target))]);
                self.out().emit(CONTEXT, &row);
            }
            "print_listing" => {
                self.ready_to_print = true;
                let mut out = String::new();
                let mut section = -1;
                for Delta { row, .. } in proto::deltas(event.data).into_iter().filter(|d| !d.gone) {
                    let Some(l) = Line::of(&row) else { continue };
                    if l.section != section {
                        if section >= 0 { out.push('\n'); }
                        section = l.section;
                    }
                    if l.rank == 0 {
                        out.push_str(&l.name);
                        out.push_str(":\n");
                    } else if self.long {
                        out.push_str(&self.format_long_line(&l));
                    } else {
                        if self.inode {
                            out.push_str(&pad_left_space(&decimal(l.ino), l.ino_w));
                            out.push(' ');
                        }
                        out.push_str(&self.display_name(&l, true));
                        out.push('\n');
                    }
                }
                if !out.is_empty() { self.out().text(STDOUT, &out); }
            }
            "finish" => {
                let code = self.failed as u8;
                self.out().exit(code);
            }
            _ => unreachable!(),
        }
    }
}
