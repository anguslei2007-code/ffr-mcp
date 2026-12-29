// fsops.rs — path string helpers, walking, BFS DirQueue, checkpoint state, glob matching.
use std::collections::VecDeque;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

use serde_json::Value;

use crate::util::{py_json, Args};

/// os.path.abspath(): absolute path + lexical normpath (collapses "." and "..")
pub fn py_abspath(p: &str) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| PathBuf::from(p));
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.has_root() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn abspath_str(p: &str) -> String {
    py_abspath(p).to_string_lossy().into_owned()
}

/// True for Win32 device/pipe namespaces and DOS reserved device names
/// (CON, NUL, COM1, ...). Opening these as regular files can block forever
/// (named pipes/devices) or talk to hardware, so file tools reject them.
pub fn is_device_or_pipe_path(p: &str) -> bool {
    let s = p.trim();
    if s.is_empty() {
        return false;
    }
    let low = s.to_ascii_lowercase();
    if low.starts_with("\\\\.\\") || low.starts_with("//./") {
        return true;
    }
    if low.starts_with("\\\\?\\") || low.starts_with("//?/") {
        let rest = &low[4..];
        if rest.starts_with("globalroot")
            || rest.starts_with("pipe\\")
            || rest.starts_with("mailslot\\")
        {
            return true;
        }
    }
    let norm = s.replace('/', "\\");
    for comp in norm.split('\\') {
        if comp.is_empty() || comp == "." || comp == ".." {
            continue;
        }
        if comp.len() == 2 && comp.as_bytes()[0].is_ascii_alphabetic() && comp.as_bytes()[1] == b':'
        {
            continue;
        }
        let base = comp.split(':').next().unwrap_or(comp);
        let stem = base
            .split('.')
            .next()
            .unwrap_or(base)
            .trim_end_matches(' ')
            .to_ascii_lowercase();
        let reserved = matches!(
            stem.as_str(),
            "con" | "prn" | "aux" | "nul" | "conin$" | "conout$" | "clock$"
        ) || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0');
        if reserved {
            return true;
        }
    }
    false
}

pub fn reject_device_path(cmd: &str, p: &str) -> Result<(), String> {
    if is_device_or_pipe_path(p) {
        Err(format!(
            "ff {}: refusing device/pipe path '{}'; use a regular file or directory",
            cmd, p
        ))
    } else {
        Ok(())
    }
}

pub fn dirname_str(p: &str) -> String {
    if p.is_empty() {
        return String::new();
    }
    let path = Path::new(p);
    match path.parent() {
        Some(par) => par.to_string_lossy().into_owned(),
        None => {
            if path.has_root() {
                p.to_string()
            } else {
                String::new()
            }
        }
    }
}

pub fn basename_str(p: &str) -> String {
    Path::new(p)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn relpath_str(path: &str, root: &str) -> String {
    let p = Path::new(path);
    let r = Path::new(root);
    match p.strip_prefix(r) {
        Ok(rel) => {
            let s = rel.to_string_lossy().into_owned();
            if s.is_empty() {
                ".".to_string()
            } else {
                s
            }
        }
        Err(_) => path.to_string(),
    }
}

pub fn depth_rel(path: &str, root: &str) -> usize {
    let rel = relpath_str(path, root);
    if rel == "." {
        0
    } else {
        rel.matches(std::path::MAIN_SEPARATOR).count() + 1
    }
}

pub fn mtime_ns(md: &fs::Metadata) -> i64 {
    match md.modified() {
        Ok(t) => match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64 * 1_000_000_000 + d.subsec_nanos() as i64,
            Err(e) => {
                -(e.duration().as_secs() as i64 * 1_000_000_000
                    + e.duration().subsec_nanos() as i64)
            }
        },
        Err(_) => 0,
    }
}

pub fn mtime_secs(md: &fs::Metadata) -> i64 {
    mtime_ns(md) / 1_000_000_000
}

/// Python walk()/classify(): 'd' | 'f'; None = symlink / junction / unreadable.
pub fn classify_entry(e: &fs::DirEntry) -> Option<char> {
    let ft = e.file_type().ok()?;
    if ft.is_symlink() {
        return None;
    }
    if ft.is_dir() {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if let Ok(md) = e.metadata() {
                if md.file_attributes() & 0x400 != 0 {
                    return None; // reparse point (junction)
                }
            }
        }
        Some('d')
    } else {
        Some('f')
    }
}

/// Python walk(root, want="f") order: stack DFS, dirs pushed in readdir order, LIFO.
/// Visits files with a callback so callers do not have to materialize the
/// complete file list in memory; the callback returns false to stop early.
pub fn walk_files_visit<F: FnMut(&Path) -> bool>(root: &Path, mut visit: F) -> bool {
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let rd = match fs::read_dir(&d) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for ent in rd {
            let e = match ent {
                Ok(e) => e,
                Err(_) => continue,
            };
            match classify_entry(&e) {
                Some('d') => stack.push(e.path()),
                Some(_) if !visit(&e.path()) => return false,
                Some(_) => {}
                None => {}
            }
        }
    }
    true
}

pub struct DirQueue {
    pub q: VecDeque<String>,
    pub deadline: Option<Instant>,
    pub done: u64,
}

impl DirQueue {
    pub fn new(root: &str, pending: Option<Vec<String>>, budget: Option<f64>) -> DirQueue {
        let q: VecDeque<String> = match pending {
            Some(p) if !p.is_empty() => p.into_iter().collect(),
            _ => {
                let mut d = VecDeque::new();
                d.push_back(root.to_string());
                d
            }
        };
        let deadline = match budget {
            Some(b) if b > 0.0 => std::time::Duration::try_from_secs_f64(b)
                .ok()
                .map(|d| Instant::now() + d),
            _ => None,
        };
        DirQueue {
            q,
            deadline,
            done: 0,
        }
    }
    pub fn next(&mut self) -> Option<String> {
        if let Some(dl) = self.deadline {
            if Instant::now() >= dl {
                return None;
            }
        }
        let d = self.q.pop_front()?;
        self.done += 1;
        Some(d)
    }
    pub fn push(&mut self, d: String) {
        self.q.push_back(d);
    }
    pub fn pending(&self) -> Vec<String> {
        self.q.iter().cloned().collect()
    }
    pub fn is_paused(&self) -> bool {
        !self.q.is_empty()
    }
}

// --------------------------------------------------------------------------- //
// checkpoint state files
// --------------------------------------------------------------------------- //
pub fn state_auto_path(cmd: &str, root: &str) -> String {
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(cmd.as_bytes());
    h.update(b"\0");
    h.update(root.as_bytes());
    let digest = h.finalize();
    let mut hex = String::new();
    for b in digest.iter() {
        hex.push_str(&format!("{:02x}", b));
    }
    let mut p = std::env::temp_dir();
    p.push(format!("ff-{}-{}.state.json", cmd, &hex[..12]));
    p.to_string_lossy().into_owned()
}

const STATE_MAGIC: &str = "ff-state-v1";

fn state_has_magic(v: &Value) -> bool {
    v.as_object()
        .and_then(|o| o.get("ff_state"))
        .and_then(|x| x.as_str())
        == Some(STATE_MAGIC)
}

fn path_is_state_file(path: &str) -> bool {
    let Ok(data) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(v) = serde_json::from_str::<Value>(&data) else {
        return false;
    };
    state_has_magic(&v)
}

pub fn resolve_state(a: &Args, cmd: &str, root: &str) -> Result<String, String> {
    match a.opt_str("state") {
        Some(s) if !s.is_empty() => {
            let p = abspath_str(&s);
            let path = Path::new(&p);
            if path.is_dir() {
                return Err(format!(
                    "ff: --state must name a file, not a directory: {}",
                    p
                ));
            }
            if path.exists() && !path_is_state_file(&p) {
                return Err(format!(
                    "ff: refusing to overwrite or delete non-state file via --state: {}",
                    p
                ));
            }
            Ok(p)
        }
        _ => Ok(state_auto_path(cmd, root)),
    }
}

pub fn load_state(path: &str, cmd: &str, root: &str) -> Option<Value> {
    let data = fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&data).ok()?;
    if !state_has_magic(&v) {
        return None;
    }
    let o = v.as_object()?;
    if o.get("v").and_then(|x| x.as_i64()) != Some(2) {
        return None;
    }
    if o.get("cmd").and_then(|x| x.as_str()) != Some(cmd) {
        return None;
    }
    if o.get("root").and_then(|x| x.as_str()) != Some(root) {
        return None;
    }
    Some(v)
}

pub fn save_state(path: &str, st: &Value) -> bool {
    let p = Path::new(path);
    if p.exists() && !path_is_state_file(path) {
        eprintln!("ff: refusing to overwrite non-state file {}", path);
        return false;
    }
    let mut stv = st.clone();
    if let Value::Object(m) = &mut stv {
        m.insert("ff_state".into(), Value::String(STATE_MAGIC.into()));
    }
    let body = py_json(&stv);
    if let Err(e) = crate::util::atomic_write(p, body.as_bytes()) {
        eprintln!("ff: could not save state {}: {}", path, e);
        return false;
    }
    true
}

pub fn drop_state(path: &str) {
    let p = Path::new(path);
    if !p.exists() {
        return;
    }
    if path_is_state_file(path) {
        let _ = fs::remove_file(p);
    } else {
        eprintln!(
            "ff: refusing to delete non-state file while clearing checkpoint state: {}",
            path
        );
    }
}

// --------------------------------------------------------------------------- //
// fnmatch-style glob (name matching, index excludes)
// --------------------------------------------------------------------------- //
pub struct Glob {
    re: regex::Regex,
}

impl Glob {
    pub fn new(pat: &str, case_insensitive: bool) -> Glob {
        let mut r = String::new();
        if case_insensitive {
            r.push_str("(?is)");
        } else {
            r.push_str("(?s)");
        }
        r.push('^');
        let chars: Vec<char> = pat.chars().collect();
        let mut i = 0usize;
        while i < chars.len() {
            let c = chars[i];
            match c {
                '*' => r.push_str(".*"),
                '?' => r.push('.'),
                '[' => {
                    let mut j = i + 1;
                    if j < chars.len() && chars[j] == '!' {
                        j += 1;
                    }
                    if j < chars.len() && chars[j] == ']' {
                        j += 1;
                    }
                    while j < chars.len() && chars[j] != ']' {
                        j += 1;
                    }
                    if j >= chars.len() {
                        r.push_str("\\[");
                    } else {
                        let mut stuff: String = chars[i + 1..j].iter().collect();
                        let neg = stuff.starts_with('!') || stuff.starts_with('^');
                        if neg {
                            stuff = stuff[1..].to_string();
                        }
                        let mut cls = String::new();
                        if neg {
                            cls.push('^');
                        }
                        for ch in stuff.chars() {
                            match ch {
                                '\\' => cls.push_str("\\\\"),
                                '[' => cls.push_str("\\["),
                                '^' if cls.is_empty() => cls.push_str("\\^"),
                                _ => cls.push(ch),
                            }
                        }
                        r.push('[');
                        r.push_str(&cls);
                        r.push(']');
                        i = j;
                    }
                }
                _ => r.push_str(&regex::escape(&c.to_string())),
            }
            i += 1;
        }
        r.push('$');
        let re = regex::Regex::new(&r).unwrap_or_else(|_| regex::Regex::new("(?s)^$").unwrap());
        Glob { re }
    }
    pub fn is_match(&self, s: &str) -> bool {
        self.re.is_match(s)
    }
}

pub fn match_name(name: &str, pat: &str) -> bool {
    Glob::new(pat, cfg!(windows)).is_match(name)
}

// --------------------------------------------------------------------------- //
// small parallel helpers (scoped threads, deterministic input order)
// --------------------------------------------------------------------------- //

/// Worker count for parallel tree scans: enough to hide directory-scan
/// latency, capped so small trees do not pay for a large pool.
pub fn par_threads() -> usize {
    std::thread::available_parallelism()
        .map(|v| v.get())
        .unwrap_or(1)
        .clamp(1, 8)
}

/// How long an idle pool worker spins (with yields) before parking on the
/// condvar. Waking a parked thread costs hundreds of µs on Windows, which is
/// more than an idle gap between batches (and more than a small scan's total
/// work), so short gaps must not park.
const POOL_IDLE_SPIN: std::time::Duration = std::time::Duration::from_millis(3);

fn pool_spin_pause(tick: u32) {
    std::hint::spin_loop();
    if tick & 0xff == 0xff {
        std::thread::yield_now();
    }
}

/// Persistent scoped worker pool for one command: worker threads are spawned
/// once and reused by every `map` call. Thread creation costs hundreds of µs on
/// Windows, so the per-batch `thread::scope` that `par_map` used dominated
/// multi-batch scans (3 batches of tree tools, 15 batches of grep).
///
/// `Pool::new(scope, threads, &f)` must be called inside a
/// `std::thread::scope(|scope| ...)`; `f` must outlive that scope. `map` blocks
/// until every item is done and returns results in input order.
pub struct Pool<'scope, T: Send, R: Send> {
    shared: std::sync::Arc<PoolShared<T, R>>,
    rx_res: std::sync::mpsc::Receiver<(usize, R)>,
    /// Deferred worker spawner: called by the first `map` *after* the items
    /// are queued, so thread creation overlaps with the first batch's work
    /// (spawning all threads up front serialized ~3.5 ms of thread starts
    /// before any work started).
    spawn: Option<Box<dyn FnMut() + 'scope>>,
}

struct PoolShared<T, R> {
    queue: std::sync::Mutex<PoolQueue<T>>,
    /// Items submitted and not yet finished by a worker; `map` waits for zero.
    /// Atomic so the waiting main thread can poll it while spinning.
    active: std::sync::atomic::AtomicUsize,
    /// Bumped after every `map` submission; idle workers poll it while spinning
    /// and the condvar covers parked ones.
    epoch: std::sync::atomic::AtomicU64,
    shutdown: std::sync::atomic::AtomicBool,
    work_cv: std::sync::Condvar,
    done_cv: std::sync::Condvar,
    tx_res: std::sync::mpsc::Sender<(usize, R)>,
}

struct PoolQueue<T> {
    items: VecDeque<(usize, T)>,
    shutdown: bool,
}

fn pool_worker<T, R, F>(shared: &PoolShared<T, R>, f: &F)
where
    T: Send,
    R: Send,
    F: Fn(&T) -> R + ?Sized,
{
    use std::sync::atomic::Ordering;
    let mut seen = 0u64;
    loop {
        if shared.shutdown.load(Ordering::Acquire) {
            return;
        }
        // Grab the next item, waiting if there is none.
        let (idx, item) = 'get: loop {
            {
                let mut g = shared.queue.lock().unwrap();
                if let Some(j) = g.items.pop_front() {
                    break 'get j;
                }
                let ep = shared.epoch.load(Ordering::Acquire);
                if ep != seen {
                    seen = ep;
                    continue;
                }
            }
            // Idle: spin briefly, then park on the condvar.
            let deadline = std::time::Instant::now() + POOL_IDLE_SPIN;
            let mut tick: u32 = 0;
            loop {
                if shared.shutdown.load(Ordering::Acquire) {
                    return;
                }
                if shared.epoch.load(Ordering::Acquire) != seen {
                    continue 'get;
                }
                if std::time::Instant::now() >= deadline {
                    let mut g = shared.queue.lock().unwrap();
                    loop {
                        if g.shutdown {
                            return;
                        }
                        if let Some(j) = g.items.pop_front() {
                            break 'get j;
                        }
                        seen = shared.epoch.load(Ordering::Acquire);
                        g = shared.work_cv.wait(g).unwrap();
                    }
                }
                tick = tick.wrapping_add(1);
                pool_spin_pause(tick);
            }
        };
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&item)));
        drop(item);
        match res {
            Ok(r) => {
                let _ = shared.tx_res.send((idx, r));
                if shared.active.fetch_sub(1, Ordering::AcqRel) == 1 {
                    let g = shared.queue.lock().unwrap();
                    drop(g);
                    shared.done_cv.notify_all();
                }
            }
            Err(p) => {
                // A panicking worker must still release `map` (the missing
                // result is reported there).
                shared.active.fetch_sub(1, Ordering::AcqRel);
                let g = shared.queue.lock().unwrap();
                drop(g);
                shared.done_cv.notify_all();
                std::panic::resume_unwind(p);
            }
        }
    }
}

impl<'scope, T: Send, R: Send> Pool<'scope, T, R> {
    pub fn new<F>(
        scope: &'scope std::thread::Scope<'scope, '_>,
        threads: usize,
        f: &'scope F,
    ) -> Pool<'scope, T, R>
    where
        T: 'scope,
        R: 'scope,
        F: Fn(&T) -> R + Send + Sync + ?Sized,
    {
        let threads = threads.max(1);
        let (tx_res, rx_res) = std::sync::mpsc::channel::<(usize, R)>();
        let shared = std::sync::Arc::new(PoolShared {
            queue: std::sync::Mutex::new(PoolQueue {
                items: VecDeque::new(),
                shutdown: false,
            }),
            active: std::sync::atomic::AtomicUsize::new(0),
            epoch: std::sync::atomic::AtomicU64::new(0),
            shutdown: std::sync::atomic::AtomicBool::new(false),
            work_cv: std::sync::Condvar::new(),
            done_cv: std::sync::Condvar::new(),
            tx_res,
        });
        let cancel = crate::mcp::current_cancel();
        let spawn_shared = shared.clone();
        let spawn: Box<dyn FnMut() + 'scope> = Box::new(move || {
            for _ in 0..threads {
                let shared = spawn_shared.clone();
                let cancel = cancel.clone();
                scope.spawn(move || {
                    crate::mcp::set_current_cancel(cancel);
                    pool_worker(&shared, f);
                });
            }
        });
        Pool {
            shared,
            rx_res,
            spawn: Some(spawn),
        }
    }

    /// Run `f` over `items` on the pool; results keep input order.
    pub fn map(&mut self, items: Vec<T>) -> Vec<R> {
        use std::sync::atomic::Ordering;
        let n = items.len();
        if n == 0 {
            return Vec::new();
        }
        {
            let mut g = self.shared.queue.lock().unwrap();
            g.items.reserve(n);
            for (i, it) in items.into_iter().enumerate() {
                g.items.push_back((i, it));
            }
            self.shared.active.fetch_add(n, Ordering::AcqRel);
            self.shared.epoch.fetch_add(1, Ordering::Release);
        }
        // Start the workers only now that items are queued: each thread begins
        // pulling work the moment it starts, overlapping spawn with the batch.
        if let Some(mut spawn) = self.spawn.take() {
            spawn();
        }
        self.shared.work_cv.notify_all();
        // Wait for completion: spin while workers are active (they are running
        // right now), park only if the batch outlasts the spin window.
        let deadline = std::time::Instant::now() + POOL_IDLE_SPIN;
        let mut tick: u32 = 0;
        while self.shared.active.load(Ordering::Acquire) != 0 {
            if std::time::Instant::now() >= deadline {
                let mut g = self.shared.queue.lock().unwrap();
                loop {
                    if self.shared.active.load(Ordering::Acquire) == 0 {
                        break;
                    }
                    g = self.shared.done_cv.wait(g).unwrap();
                }
                break;
            }
            tick = tick.wrapping_add(1);
            pool_spin_pause(tick);
        }
        let mut out: Vec<Option<R>> = (0..n).map(|_| None).collect();
        for (i, r) in self.rx_res.try_iter() {
            out[i] = Some(r);
        }
        out.into_iter()
            .map(|v| v.expect("Pool::map: worker result missing"))
            .collect()
    }
}

impl<T: Send, R: Send> Drop for Pool<'_, T, R> {
    fn drop(&mut self) {
        self.shared
            .shutdown
            .store(true, std::sync::atomic::Ordering::Release);
        {
            let mut g = self.shared.queue.lock().unwrap();
            g.shutdown = true;
        }
        self.shared.work_cv.notify_all();
    }
}
