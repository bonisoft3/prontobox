use crate::bridge::HostBridge;
use crate::system::{normalize_host_rel, ProntoSystem};
use pronto_cli::proto::{
    entries, handle_from, Entry, CLOSE_FILE, DIR, ENTRIES, ERROR, LIST, OPEN_READ, READ_FILE,
    READ_STDIN, STAT, STAT_FOLLOW, STDERR, STDOUT, SYMLINK_KIND,
};
use std::future::Future;
use yash_env::io::Fd;
use yash_env::system::concurrency::{ReadAll, WriteAll};

pub trait GuestIo {
    fn read_stdin(&self) -> impl Future<Output = Result<Vec<u8>, String>>;
    fn read_file(&self, path: &str) -> impl Future<Output = Result<Vec<u8>, String>>;
    fn stat_entry(&self, path: &str, follow: bool) -> impl Future<Output = Result<Entry, String>>;
    fn list_dir(&self, path: &str) -> impl Future<Output = Result<Vec<Entry>, String>>;
    fn write_stdout(&self, data: &[u8]) -> impl Future<Output = ()>;
    fn write_stderr(&self, data: &[u8]) -> impl Future<Output = ()>;
}

pub async fn bridge_read_file(bridge: &HostBridge, host_path: &str) -> Result<Vec<u8>, String> {
    let (op, data) = bridge.call(OPEN_READ, host_path.as_bytes().to_vec()).await;
    if op == ERROR {
        return Err(String::from_utf8_lossy(&data).into_owned());
    }
    let handle = handle_from(&data).unwrap_or(0);
    let mut out = Vec::new();
    let mut read_err: Option<String> = None;
    loop {
        let (cop, cdata) = bridge.call(READ_FILE, handle.to_le_bytes().to_vec()).await;
        if cop == ERROR {
            read_err = Some(String::from_utf8_lossy(&cdata).into_owned());
            break;
        }
        if cdata.is_empty() {
            break;
        }
        out.extend_from_slice(&cdata);
    }
    let _ = bridge.call(CLOSE_FILE, handle.to_le_bytes().to_vec()).await;
    match read_err {
        Some(e) => Err(e),
        None => Ok(out),
    }
}

pub async fn bridge_stat(bridge: &HostBridge, host_path: &str, follow: bool) -> Result<Entry, String> {
    let req = if follow { STAT_FOLLOW } else { STAT };
    let (op, data) = bridge.call(req, host_path.as_bytes().to_vec()).await;
    if op != ENTRIES {
        return Err(String::from_utf8_lossy(&data).into_owned());
    }
    entries(&data)
        .into_iter()
        .next()
        .ok_or_else(|| String::from("missing stat entry"))
}

pub async fn bridge_list(bridge: &HostBridge, host_path: &str) -> Result<Vec<Entry>, String> {
    let (op, data) = bridge.call(LIST, host_path.as_bytes().to_vec()).await;
    if op != ENTRIES {
        return Err(String::from_utf8_lossy(&data).into_owned());
    }
    let mut list = entries(&data);
    list.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(list)
}

pub struct WalkResult {
    pub files: Vec<String>,
    pub errors: Vec<String>,
}

pub async fn collect_recursive<I: GuestIo>(
    io: &I,
    root: &str,
    follow: bool,
) -> Result<WalkResult, String> {
    let first = io.stat_entry(root, true).await?;
    if first.kind != DIR {
        return Ok(WalkResult { files: vec![String::from(root)], errors: Vec::new() });
    }
    let mut res = WalkResult { files: Vec::new(), errors: Vec::new() };
    let init_anc = if follow && (first.ino != 0 || first.dev != 0) {
        vec![(first.dev, first.ino)]
    } else {
        Vec::new()
    };
    let mut stack: Vec<(String, Vec<(u64, u64)>)> = vec![(String::from(root), init_anc)];
    while let Some((dir, ancestors)) = stack.pop() {
        let children = match io.list_dir(&dir).await {
            Ok(c) => c,
            Err(e) => {
                res.errors.push(format!("{dir}: {e}"));
                continue;
            }
        };
        let mut subdirs: Vec<(String, Vec<(u64, u64)>)> = Vec::new();
        for ent in children {
            let child_path = if dir == "." {
                ent.name.clone()
            } else if dir.ends_with('/') {
                format!("{dir}{}", ent.name)
            } else {
                format!("{dir}/{}", ent.name)
            };
            if ent.kind == DIR {
                let mut next_anc = ancestors.clone();
                if follow && (ent.ino != 0 || ent.dev != 0) {
                    next_anc.push((ent.dev, ent.ino));
                }
                subdirs.push((child_path, next_anc));
            } else if ent.kind == SYMLINK_KIND && follow {
                match io.stat_entry(&child_path, true).await {
                    Ok(resolved) => {
                        if resolved.kind == DIR {
                            let id = (resolved.dev, resolved.ino);
                            if (id.0 != 0 || id.1 != 0) && ancestors.contains(&id) {
                                res.errors.push(format!("{child_path}: recursive directory loop"));
                            } else {
                                let mut next_anc = ancestors.clone();
                                if id.0 != 0 || id.1 != 0 {
                                    next_anc.push(id);
                                }
                                subdirs.push((child_path, next_anc));
                            }
                        } else {
                            res.files.push(child_path);
                        }
                    }
                    Err(e) => {
                        res.errors.push(format!("{child_path}: {e}"));
                    }
                }
            } else if ent.kind != SYMLINK_KIND || follow {
                res.files.push(child_path);
            }
        }
        for s in subdirs.into_iter().rev() {
            stack.push(s);
        }
    }
    Ok(res)
}

pub struct BridgeIo<'a>(pub &'a HostBridge);

impl GuestIo for BridgeIo<'_> {
    async fn read_stdin(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        loop {
            let (op, data) = self.0.call(READ_STDIN, Vec::new()).await;
            if op == ERROR {
                return Err(String::from_utf8_lossy(&data).into_owned());
            }
            if data.is_empty() {
                return Ok(out);
            }
            out.extend_from_slice(&data);
        }
    }

    async fn read_file(&self, path: &str) -> Result<Vec<u8>, String> {
        bridge_read_file(self.0, path).await
    }

    async fn stat_entry(&self, path: &str, follow: bool) -> Result<Entry, String> {
        bridge_stat(self.0, path, follow).await
    }

    async fn list_dir(&self, path: &str) -> Result<Vec<Entry>, String> {
        bridge_list(self.0, path).await
    }

    async fn write_stdout(&self, data: &[u8]) { self.0.push_out(STDOUT, data); }
    async fn write_stderr(&self, data: &[u8]) { self.0.push_out(STDERR, data); }
}

pub struct ShellIo<'a>(pub &'a ProntoSystem);

impl GuestIo for ShellIo<'_> {
    async fn read_stdin(&self) -> Result<Vec<u8>, String> {
        self.0.read_all(Fd::STDIN).await.map_err(|e| format!("stdin: {e}"))
    }

    async fn read_file(&self, path: &str) -> Result<Vec<u8>, String> {
        let cwd = self.0.current_virtual_cwd();
        let host_path = normalize_host_rel(&cwd, path);
        bridge_read_file(&self.0.bridge, &host_path).await
    }

    async fn stat_entry(&self, path: &str, follow: bool) -> Result<Entry, String> {
        let cwd = self.0.current_virtual_cwd();
        let host_path = normalize_host_rel(&cwd, path);
        bridge_stat(&self.0.bridge, &host_path, follow).await
    }

    async fn list_dir(&self, path: &str) -> Result<Vec<Entry>, String> {
        let cwd = self.0.current_virtual_cwd();
        let host_path = normalize_host_rel(&cwd, path);
        bridge_list(&self.0.bridge, &host_path).await
    }

    async fn write_stdout(&self, data: &[u8]) { let _ = self.0.write_all(Fd::STDOUT, data).await; }
    async fn write_stderr(&self, data: &[u8]) { let _ = self.0.write_all(Fd::STDERR, data).await; }
}
