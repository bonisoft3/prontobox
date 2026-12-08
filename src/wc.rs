//! wc [-l] [-w] [-c] [-m] [-L] [FILE...]: count lines, words, bytes, chars, and max line width.
use crate::common::{err_msg, pad_left_space, StreamState, STREAM_NAMES};
use crate::help;
use alloc::{string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, decimal, Out, STDERR, STDOUT};

#[derive(Default)]
struct Counts {
    lines: u64,
    words: u64,
    bytes: u64,
    chars: u64,
    max_line: u64,
    in_word: bool,
    cur_line_chars: u64,
    utf8_rem: u8,
}

#[derive(Default)]
pub struct Wc {
    show_lines: bool,
    show_words: bool,
    show_bytes: bool,
    show_chars: bool,
    show_max_line: bool,
    cur: Counts,
    total: Counts,
    records: Vec<(Counts, Option<String>)>,
    stream: StreamState,
    rows: Vec<u8>,
}

impl Wc {
    fn none_set(&self) -> bool {
        !self.show_lines && !self.show_words && !self.show_bytes && !self.show_chars && !self.show_max_line
    }

    fn format_row(&self, c: &Counts, name: Option<&str>, width: usize) -> String {
        let mut cols: Vec<String> = Vec::new();
        let all_default = self.none_set();
        if self.show_lines || all_default {
            cols.push(pad_left_space(&decimal(c.lines), width));
        }
        if self.show_words || all_default {
            cols.push(pad_left_space(&decimal(c.words), width));
        }
        if self.show_chars {
            cols.push(pad_left_space(&decimal(c.chars), width));
        }
        if self.show_bytes || all_default {
            cols.push(pad_left_space(&decimal(c.bytes), width));
        }
        if self.show_max_line {
            cols.push(pad_left_space(&decimal(c.max_line), width));
        }
        let mut line = cols.join(" ");
        if let Some(n) = name {
            line.push(' ');
            line.push_str(n);
        }
        line.push('\n');
        line
    }

    fn end_current(&mut self) {
        self.cur.max_line = self.cur.max_line.max(self.cur.cur_line_chars);
        let c = core::mem::take(&mut self.cur);
        self.total.lines += c.lines;
        self.total.words += c.words;
        self.total.bytes += c.bytes;
        self.total.chars += c.chars;
        self.total.max_line = self.total.max_line.max(c.max_line);
        let label = if self.stream.had_non_stdin_args {
            Some(self.stream.current.clone())
        } else {
            None
        };
        self.records.push((c, label));
    }
}

impl Rules for Wc {
    fn implements(&self, name: &str) -> bool { STREAM_NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        self.stream.guard(name)
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        if self.stream.handle_mechanical(name, event, &mut self.rows) {
            return;
        }
        match name {
            "read_args" => {
                let mut opts_done = false;
                let mut files = Vec::new();
                for a in args(event.data) {
                    if !opts_done && a == "--" {
                        opts_done = true;
                        continue;
                    }
                    if !opts_done && a == "--help" {
                        if let Some(txt) = help::full_help("wc") {
                            Out(&mut self.rows).text(STDOUT, &txt);
                        }
                        self.stream.inputs.clear();
                        return;
                    }
                    if !opts_done && a.starts_with("--") {
                        match a.as_str() {
                            "--lines" => self.show_lines = true,
                            "--words" => self.show_words = true,
                            "--bytes" => self.show_bytes = true,
                            "--chars" => self.show_chars = true,
                            "--max-line-length" => self.show_max_line = true,
                            _ => {
                                Out(&mut self.rows).text(STDERR, &help::invalid_opt("wc", &a));
                                self.stream.failed = true;
                                return;
                            }
                        }
                        continue;
                    }
                    if !opts_done && a.starts_with('-') && a.len() > 1 {
                        for ch in a[1..].chars() {
                            match ch {
                                'l' => self.show_lines = true,
                                'w' => self.show_words = true,
                                'c' => self.show_bytes = true,
                                'm' => self.show_chars = true,
                                'L' => self.show_max_line = true,
                                other => {
                                    Out(&mut self.rows).text(STDERR, &help::invalid_short("wc", other));
                                    self.stream.failed = true;
                                    return;
                                }
                            }
                        }
                    } else {
                        files.push(a);
                    }
                }
                self.stream.set_inputs(files);
            }
            "fail_open" => {
                self.stream.failed = true;
                let msg = concat(&["wc: ", &self.stream.current, ": ", &err_msg(event.data, 0), "\n"]);
                Out(&mut self.rows).text(STDERR, &msg);
            }
            "process" => {
                if event.data.is_empty() {
                    self.stream.at_eof = true;
                    self.end_current();
                } else {
                    (self.cur.lines, self.cur.words, self.cur.in_word) =
                        count(event.data, self.cur.lines, self.cur.words, self.cur.in_word);
                    self.cur.bytes += event.data.len() as u64;
                    if self.show_chars || self.show_max_line {
                        update_chars_and_width(event.data, &mut self.cur);
                    }
                }
            }
            "finish" => {
                let single_stdin_default = self.none_set() && self.records.len() == 1 && !self.stream.had_non_stdin_args;
                let width = if single_stdin_default {
                    7
                } else if self.records.len() <= 1 && !self.stream.had_non_stdin_args {
                    1
                } else {
                    let mut m = self.total.bytes.max(self.total.lines).max(self.total.words).max(self.total.chars).max(self.total.max_line);
                    if let Some((first, _)) = self.records.first() {
                        if self.records.len() == 1 {
                            m = first.bytes.max(first.lines).max(first.words).max(first.chars).max(first.max_line);
                        }
                    }
                    let mut w = decimal(m).len();
                    if self.records.len() == 1 {
                        let shown = usize::from(self.show_lines) + usize::from(self.show_words) + usize::from(self.show_bytes) + usize::from(self.show_chars) + usize::from(self.show_max_line);
                        if shown == 1 { w = 1; } else { w = w.max(1); }
                    }
                    w
                };
                let mut text = String::new();
                for (c, lbl) in &self.records {
                    text.push_str(&self.format_row(c, lbl.as_deref(), width));
                }
                if self.records.len() > 1 {
                    text.push_str(&self.format_row(&self.total, Some("total"), width));
                }
                let mut out = Out(&mut self.rows);
                if !text.is_empty() {
                    out.text(STDOUT, &text);
                }
                out.exit(if self.stream.failed { 1 } else { 0 });
            }
            _ => unreachable!(),
        }
    }
}

fn update_chars_and_width(data: &[u8], c: &mut Counts) {
    for &b in data {
        if c.utf8_rem > 0 && (b & 0xc0) == 0x80 {
            c.utf8_rem -= 1;
        } else {
            c.chars += 1;
            c.utf8_rem = if b < 0x80 {
                0
            } else if b >= 0xf0 {
                3
            } else if b >= 0xe0 {
                2
            } else if b >= 0xc0 {
                1
            } else {
                0
            };
            match b {
                b'\n' => {
                    c.max_line = c.max_line.max(c.cur_line_chars);
                    c.cur_line_chars = 0;
                }
                b'\r' | b'\x0c' => {}
                b'\t' => {
                    c.cur_line_chars = (c.cur_line_chars / 8 + 1) * 8;
                }
                _ if b >= 0x20 && b != 0x7f => {
                    c.cur_line_chars += 1;
                }
                _ => {}
            }
        }
    }
}

fn count(data: &[u8], mut lines: u64, mut words: u64, in_word: bool) -> (u64, u64, bool) {
    let space = |c: u8| (c == b' ') | (c.wrapping_sub(b'\t') < 5);
    let mut before = !in_word;
    for block in data.chunks(255) {
        let mut starts = (before & !space(block[0])) as u8;
        for w in block.windows(2) { starts += (space(w[0]) & !space(w[1])) as u8 }
        let mut newlines = 0u8;
        for &c in block { newlines += (c == b'\n') as u8 }
        words += starts as u64;
        lines += newlines as u64;
        before = space(block[block.len() - 1]);
    }
    (lines, words, !before)
}
