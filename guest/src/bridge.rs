use pronto_cli::proto::{Out, CLOSE_FILE, COMMIT_TEMP, ERROR, EXIT, FILE, STDERR};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::future::poll_fn;
use std::rc::{Rc, Weak};
use std::task::{Poll, Waker};
use yash_env::system::r#virtual::OpenFileDescription;

pub enum HostOfd {
    Stdin { buf: Vec<u8>, pos: usize, eof: bool },
    Stdout,
    Stderr,
    HostRead { handle: u32, buf: Vec<u8>, pos: usize, eof: bool },
    HostWrite { handle: u32, target: String },
}

pub struct HostOfdEntry {
    pub weak: Weak<RefCell<OpenFileDescription>>,
    pub kind: HostOfd,
}

enum PendingClose {
    Read(u32),
    Write { handle: u32, target: String },
}

struct PendingOp {
    req_op: u8,
    req_data: Vec<u8>,
    result: RefCell<Option<(u8, Vec<u8>)>>,
    waker: RefCell<Option<Waker>>,
}

pub struct HostBridge {
    queue: RefCell<VecDeque<Rc<PendingOp>>>,
    pub out_rows: RefCell<Vec<u8>>,
    pub host_fds: RefCell<BTreeMap<usize, HostOfdEntry>>,
    pending_closes: RefCell<Vec<PendingClose>>,
    draining_closes: Cell<bool>,
    pub cwd_dirty: Cell<bool>,
    commit_failed: Cell<bool>,
    next_virt_id: Cell<u64>,
}

impl HostBridge {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            queue: RefCell::new(VecDeque::new()),
            out_rows: RefCell::new(Vec::new()),
            host_fds: RefCell::new(BTreeMap::new()),
            pending_closes: RefCell::new(Vec::new()),
            draining_closes: Cell::new(false),
            cwd_dirty: Cell::new(false),
            commit_failed: Cell::new(false),
            next_virt_id: Cell::new(0),
        })
    }

    pub fn take_commit_failed(&self) -> bool {
        self.commit_failed.replace(false)
    }

    pub fn next_virt_name(&self) -> String {
        let id = self.next_virt_id.get() + 1;
        self.next_virt_id.set(id);
        format!("/dev/__pronto_fd_{id}")
    }

    pub fn register_ofd(&self, ofd: &Rc<RefCell<OpenFileDescription>>, kind: HostOfd) {
        let key = Rc::as_ptr(ofd) as usize;
        self.host_fds.borrow_mut().insert(key, HostOfdEntry { weak: Rc::downgrade(ofd), kind });
    }

    pub fn sweep_closed_fds(&self) {
        let mut map = self.host_fds.borrow_mut();
        let dead: Vec<usize> = map.iter().filter(|(_, e)| e.weak.strong_count() == 0).map(|(&k, _)| k).collect();
        for key in dead {
            if let Some(entry) = map.remove(&key) {
                match entry.kind {
                    HostOfd::HostRead { handle, .. } => self.pending_closes.borrow_mut().push(PendingClose::Read(handle)),
                    HostOfd::HostWrite { handle, target } => {
                        self.pending_closes.borrow_mut().push(PendingClose::Write { handle, target });
                    }
                    HostOfd::Stdin { .. } | HostOfd::Stdout | HostOfd::Stderr => {}
                }
            }
        }
    }

    pub async fn raw_call(&self, op: u8, data: Vec<u8>) -> (u8, Vec<u8>) {
        let pending = Rc::new(PendingOp {
            req_op: op,
            req_data: data,
            result: RefCell::new(None),
            waker: RefCell::new(None),
        });
        self.queue.borrow_mut().push_back(Rc::clone(&pending));
        poll_fn(|cx| {
            if let Some(res) = pending.result.borrow_mut().take() {
                return Poll::Ready(res);
            }
            *pending.waker.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    pub async fn drain_closes(&self) {
        if self.draining_closes.get() {
            return;
        }
        self.draining_closes.set(true);
        loop {
            let next = {
                let mut q = self.pending_closes.borrow_mut();
                if q.is_empty() { None } else { Some(q.remove(0)) }
            };
            let Some(item) = next else { break };
            match item {
                PendingClose::Read(handle) => {
                    let _ = self.raw_call(CLOSE_FILE, handle.to_le_bytes().to_vec()).await;
                }
                PendingClose::Write { handle, target } => {
                    let mut buf = Vec::with_capacity(24 + target.len());
                    buf.extend_from_slice(&handle.to_le_bytes());
                    buf.push(0); // no source precondition for shell redirection
                    buf.push(FILE);
                    buf.extend_from_slice(&0u64.to_le_bytes());
                    buf.extend_from_slice(&0u64.to_le_bytes());
                    buf.extend_from_slice(&(target.len() as u16).to_le_bytes());
                    buf.extend_from_slice(target.as_bytes());
                    let (cop, cdata) = self.raw_call(COMMIT_TEMP, buf).await;
                    if cop == ERROR || cdata.first().copied().unwrap_or(0) != 0 {
                        let msg = String::from_utf8_lossy(&cdata[1.min(cdata.len())..]);
                        self.push_out(STDERR, format!("sh: {target}: {msg}\n").as_bytes());
                        self.commit_failed.set(true);
                    } else {
                        self.cwd_dirty.set(true);
                    }
                }
            }
        }
        self.draining_closes.set(false);
    }

    pub async fn call(&self, op: u8, data: Vec<u8>) -> (u8, Vec<u8>) {
        self.sweep_closed_fds();
        self.drain_closes().await;
        self.raw_call(op, data).await
    }

    pub fn push_out(&self, op: u8, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let mut rows = self.out_rows.borrow_mut();
        Out(&mut *rows).emit(op, data);
    }

    pub fn deliver(&self, op: u8, data: &[u8]) {
        let Some(front) = self.queue.borrow_mut().pop_front() else {
            return;
        };
        *front.result.borrow_mut() = Some((op, data.to_vec()));
        let w = front.waker.borrow_mut().take();
        if let Some(w) = w {
            w.wake();
        }
    }

    pub fn take_step_output(&self, exit_code: Option<u8>) -> Vec<u8> {
        let mut rows = Vec::new();
        rows.append(&mut *self.out_rows.borrow_mut());
        if let Some(front) = self.queue.borrow().front() {
            Out(&mut rows).emit(front.req_op, &front.req_data);
        } else if let Some(code) = exit_code {
            Out(&mut rows).emit(EXIT, &[code]);
        }
        rows
    }
}
