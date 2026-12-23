use crate::{
    repo::{Repo, Worktree, worktree_status, worktrees},
    rooms::Room,
};
use anyhow::{Context, Result};
use std::{
    collections::{BTreeMap, HashSet},
    env,
    ffi::OsStr,
    fs,
    io::{self, IsTerminal},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
};

fn commit(repo: &Repo, name: &str) -> Result<String> {
    repo.git(&[
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{name}^{{commit}}"),
    ])
    .context("Cannot resolve the commit locally")
}

// Count records, not lines. File names can contain newlines and renames have two paths.
fn changes(path: &Path, ignored: &mut Vec<PathBuf>) -> Result<(Option<String>, String)> {
    let status = worktree_status(path, "--ignored=matching")?;
    let mut counts = [0usize; 3];
    for item in status.split('\0').filter(|s| !s.is_empty()) {
        let index = match item.get(..2) {
            Some("??") => 1,
            Some("!!") => {
                if let Some(name) = item.strip_prefix("!! ") {
                    ignored.push(PathBuf::from(name.trim_end_matches('/')));
                }
                2
            }
            _ => 0,
        };
        counts[index] += 1;
    }
    let mut notes = Vec::new();
    if counts[0] > 0 {
        notes.push(format!("{} changed", counts[0]));
    }
    if counts[1] > 0 {
        notes.push(format!("{} untracked", counts[1]));
    }
    let local = (!notes.is_empty()).then(|| notes.join(", "));
    if counts[2] > 0 {
        notes.push(format!("{} ignored", counts[2]));
    }
    Ok((
        local,
        if notes.is_empty() {
            "No changes reported".into()
        } else {
            notes.join(", ")
        },
    ))
}

// Measure a worktree and its dependency directories in one traversal.
// Hard links count once per worktree, even when two packages share a file.
fn measure(root: &Path, items: &mut [Item]) -> io::Result<u64> {
    let meta = root.symlink_metadata()?;
    if !meta.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let device = meta.dev();
    let mut total = meta.blocks();
    let mut seen = HashSet::new();
    let mut pending = vec![(root.to_path_buf(), None::<usize>)];
    let mut sizes = vec![0u64; items.len()];
    let mut buffer = vec![0u8; 32768];
    while let Some((dir, group)) = pending.pop() {
        read_sizes(&dir, device, &mut buffer, &mut |name, link, blocks| {
            if let Some(id) = link
                && !seen.insert(id)
            {
                return;
            }
            total += blocks;
            let mut owner = group;
            if let Some(name) = name {
                let path = dir.join(name);
                if owner.is_none()
                    && folder_kind(&path).is_some()
                    && let Ok(relative) = path.strip_prefix(root)
                {
                    owner = items.iter().position(|i| i.path == relative);
                }
                pending.push((path, owner));
            }
            if let Some(i) = owner {
                sizes[i] += blocks;
            }
        })?;
    }
    for (item, blocks) in items.iter_mut().zip(sizes) {
        if item.kind.is_directory() {
            item.kib = blocks.div_ceil(2);
        }
    }
    Ok(total.div_ceil(2))
}

// The visitor needs names only for directories and IDs only for hard links.
type Visitor<'a> = dyn FnMut(Option<&OsStr>, Option<u64>, u64) + 'a;

#[cfg(not(target_os = "macos"))]
fn read_sizes(
    dir: &Path,
    device: u64,
    _buffer: &mut [u8],
    visit: &mut Visitor<'_>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.dev() != device {
            continue;
        }
        if meta.is_dir() {
            visit(Some(&entry.file_name()), None, meta.blocks());
        } else {
            visit(None, (meta.nlink() > 1).then(|| meta.ino()), meta.blocks());
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn read_sizes(
    dir: &Path,
    device: u64,
    buffer: &mut [u8],
    visit: &mut Visitor<'_>,
) -> io::Result<()> {
    use std::os::{
        fd::AsRawFd,
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    };
    unsafe extern "C" {
        fn getattrlistbulk(fd: i32, attrs: *mut u32, buf: *mut u8, len: usize, options: u64)
        -> i32;
    }
    // Darwin sys/attr.h. Both directory and file groups have a 32-bit
    // field (mount status / link count) followed by 64-bit allocated bytes.
    const COMMON: u32 = 0x80000000 | 0x20000000 | 1 | 2 | 8 | 0x02000000; // returned, error, name, device, type, ID
    // Reserve the per-entry error field even when the lookup succeeded.
    const FSOPT_PACK_INVAL_ATTRS: u64 = 8;
    const DIR: u32 = 4 | 8;
    const FILE: u32 = 1 | 4;
    const O_DIRECTORY: i32 = 0x00100000;
    const O_NOFOLLOW_ANY: i32 = 0x20000000;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_DIRECTORY | O_NOFOLLOW_ANY)
        .open(dir)?;
    // bitmapcount (u16), reserved (u16), then five bitmaps on little-endian Macs.
    let mut attrs = [5, COMMON, 0, DIR, FILE, 0];
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    loop {
        // SAFETY: the fd stays open. attrs matches struct attrlist and the
        // kernel receives the exact writable byte length of the reusable buffer.
        let n = unsafe {
            getattrlistbulk(
                file.as_raw_fd(),
                attrs.as_mut_ptr(),
                buffer.as_mut_ptr(),
                buffer.len(),
                FSOPT_PACK_INVAL_ATTRS,
            )
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if n == 0 {
            return Ok(());
        }
        let mut data = &buffer[..];
        for _ in 0..n {
            // Darwin packs each attribute at four-byte alignment. Read bytes
            // instead of casting the variable-length records to Rust structs.
            let header = data.first_chunk::<64>().ok_or_else(invalid)?;
            let word = |i: usize| u32::from_ne_bytes(header[i * 4..i * 4 + 4].try_into().unwrap());
            let (record, rest) = data
                .split_at_checked(word(0) as usize)
                .ok_or_else(invalid)?;
            data = rest;
            let is_dir = word(10) == 2;
            if record.len() < 64
                || word(1) != COMMON
                || word(6) != 0
                || (if is_dir {
                    word(3) != DIR
                } else {
                    word(4) != FILE
                })
            {
                return Err(invalid());
            }
            if u64::from(word(9)) != device || (is_dir && word(13) & 1 != 0) {
                continue;
            }
            let blocks = u64::from_ne_bytes(header[56..64].try_into().unwrap()).div_ceil(512);
            if is_dir {
                // attrreference_t offsets are relative to the name field.
                let start = 28 + word(7) as usize;
                let name = record
                    .get(start..start + word(8) as usize)
                    .and_then(|s| s.strip_suffix(&[0]))
                    .ok_or_else(invalid)?;
                if matches!(name, b"" | b"." | b"..") || name.contains(&b'/') {
                    return Err(invalid());
                }
                visit(Some(OsStr::from_bytes(name)), None, blocks);
            } else {
                let id =
                    (word(13) > 1).then(|| u64::from_ne_bytes(header[44..52].try_into().unwrap()));
                visit(None, id, blocks);
            }
        }
    }
}

fn size(kib: u64) -> String {
    if kib < 1024 {
        format!("{kib} KiB")
    } else if kib < 1024 * 1024 {
        format!("{:.1} MiB", kib as f64 / 1024.)
    } else {
        format!("{:.1} GiB", kib as f64 / (1024. * 1024.))
    }
}

fn comparison(repo: &Repo, tree: &Worktree, base: &str) -> Result<String> {
    let tip = tree.tip.as_deref().context("Missing commit")?;
    let target = commit(repo, base)?;
    let count = repo.git(&["rev-list", "--count", &format!("{target}..{tip}")])?;
    let base = base.strip_prefix("refs/heads/").unwrap_or(base);
    Ok(if count == "0" {
        format!("tip in {base}")
    } else {
        format!("{count} ahead of {base}")
    })
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Dependencies,
    Providers,
    BuildCache,
    Vm,
    Archive,
    Other,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Dependencies => "Node dependencies",
            Self::Providers => "Terraform providers",
            Self::BuildCache => "Build caches",
            Self::Vm => "VM archive",
            Self::Archive => "Archive",
            Self::Other => "Large file",
        }
    }
    fn is_directory(self) -> bool {
        matches!(
            self,
            Self::Dependencies | Self::Providers | Self::BuildCache
        )
    }
    fn group(self) -> &'static str {
        match self {
            Self::Vm => "VM archives",
            Self::Archive => "Other archives",
            Self::Other => "Large files",
            _ => self.label(),
        }
    }
}

struct Item {
    path: PathBuf,
    kib: u64,
    kind: Kind,
}

// Folder names describe usage only. Removal always requires the whole-worktree checks.
fn folder_kind(path: &Path) -> Option<Kind> {
    if path.ends_with("node_modules") {
        Some(Kind::Dependencies)
    } else if path.ends_with(".terraform/providers") {
        Some(Kind::Providers)
    } else if path.ends_with(".next/cache") || path.ends_with(".turbo") {
        Some(Kind::BuildCache)
    } else {
        None
    }
}

fn inspect_ignored(root: &Path, ignored: Vec<PathBuf>) -> std::io::Result<Vec<Item>> {
    let device = root.metadata()?.dev();
    let mut items = Vec::new();
    let mut pending = Vec::new();
    for rel in ignored {
        let path = root.join(rel);
        if path.starts_with(root) && path != root && crate::repo::plain(&path).is_ok() {
            pending.push(path);
        }
    }
    let mut seen = HashSet::new();
    while let Some(path) = pending.pop() {
        let meta = path.symlink_metadata()?;
        if meta.dev() != device || meta.is_symlink() || !seen.insert(meta.ino()) {
            continue;
        }
        let kind;
        let kib;
        if meta.is_dir() {
            if path.ends_with(".git") || path.join(".git").try_exists()? {
                continue;
            }
            if let Some(category) = folder_kind(&path) {
                // The full scan fills in each directory's size.
                kib = 0;
                kind = category;
            } else {
                for entry in fs::read_dir(path)? {
                    pending.push(entry?.path());
                }
                continue;
            }
        } else if meta.is_file() {
            kib = meta.blocks().div_ceil(2);
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
            kind = if name.ends_with(".tvm") {
                Kind::Vm
            } else if kib < 100 * 1024 {
                continue;
            } else if [".zip", ".tar", ".tar.gz", ".tgz", ".tar.zst", ".dmg", ".xz"]
                .iter()
                .any(|ext| name.ends_with(ext))
            {
                Kind::Archive
            } else {
                Kind::Other
            };
        } else {
            continue;
        }
        items.push(Item {
            path: path.strip_prefix(root).unwrap().to_owned(),
            kib,
            kind,
        });
    }
    Ok(items)
}

struct Entry {
    name: String,
    size_kib: Option<u64>,
    changed: Option<bool>,
    managed: bool,
    ready: bool,
    attention: Option<String>,
    items: Vec<Item>,
    partial: bool,
    details: String,
}

const BLUE: &str = "110;181;255";
const LILAC: &str = "182;151;255";
const MINT: &str = "85;218;181";
const GOLD: &str = "255;193;101";
const DIM: &str = "148;163;189";
const LINE: &str = "74;88;115";

struct Ink(bool);

impl Ink {
    fn paint(&self, rgb: &str, text: impl std::fmt::Display) -> String {
        if self.0 {
            let weight = if matches!(rgb, DIM | LINE) { "" } else { "1;" };
            format!("\x1b[{weight}38;2;{rgb}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    fn heading(&self, title: &str, color: &str) {
        println!(
            "\n{}  {}",
            self.paint(color, title),
            self.paint(LINE, "─".repeat(68usize.saturating_sub(title.len())))
        );
    }

    fn bar(&self, label: &str, kib: u64, total: u64) {
        let units = (192. * kib as f64 / total.max(1) as f64)
            .round()
            .clamp(1., 192.) as usize;
        let mut bar = "█".repeat(units / 8);
        if !units.is_multiple_of(8) {
            bar.push([' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'][units % 8]);
        }
        println!(
            "  {:>10}   {}   {}",
            size(kib),
            self.paint(BLUE, format!("{bar:<24}")),
            label
        );
    }
}

fn safe(text: impl std::fmt::Display) -> String {
    text.to_string()
        .chars()
        .map(|c| if c.is_control() { '�' } else { c })
        .collect()
}

impl Entry {
    fn row(&self, ink: &Ink, status: &str) {
        let mut name = safe(&self.name);
        if name.chars().count() > 30 {
            name = name.chars().take(29).collect();
            name.push('…');
        }
        let disk = self.size_kib.map(size).unwrap_or_else(|| "unknown".into());
        println!("  {name:<30}  {disk:>10}   {}", ink.paint(DIM, status));
    }
}

fn breakdown(ink: &Ink, entries: &[Entry], total: u64) {
    let mut groups = BTreeMap::new();
    for item in entries
        .iter()
        .filter(|e| e.size_kib.is_some())
        .flat_map(|e| &e.items)
    {
        *groups.entry(item.kind).or_insert(0u64) += item.kib;
    }
    let mut rows: Vec<_> = groups
        .into_iter()
        .map(|(kind, kib)| (kind.group(), kib))
        .collect();
    rows.sort_by_key(|(_, kib)| std::cmp::Reverse(*kib));
    let listed = rows.iter().map(|(_, kib)| *kib).sum();
    if listed < total && !rows.is_empty() {
        rows.push(("Other files", total - listed));
    }
    ink.heading("Disk usage", BLUE);
    if rows.is_empty() {
        for entry in entries.iter().take(4) {
            if let Some(kib) = entry.size_kib {
                ink.bar(&safe(&entry.name), kib, total);
            }
        }
        let rest = entries.iter().skip(4).filter_map(|e| e.size_kib).sum();
        if rest > 0 {
            ink.bar("Other worktrees", rest, total);
        }
        return;
    }
    for (label, kib) in rows {
        ink.bar(label, kib, total.max(listed));
    }
    if listed > total {
        println!(
            "  {}",
            ink.paint(DIM, "Shared files can count toward multiple groups.")
        );
    }
    if let Some((entry, item)) = entries
        .iter()
        .flat_map(|e| e.items.iter().map(move |i| (e, i)))
        .filter(|(_, i)| matches!(i.kind, Kind::Vm | Kind::Archive | Kind::Other))
        .max_by_key(|(_, i)| i.kib)
    {
        println!(
            "\n  {}  {} in {}",
            ink.paint(DIM, "Largest reported file"),
            size(item.kib),
            safe(&entry.name)
        );
        println!("  {}", ink.paint(DIM, safe(item.path.display())));
    }
}

fn summary(ink: &Ink, entries: &[Entry]) {
    println!(
        "{}  {}",
        ink.paint(LILAC, "Roomkey"),
        ink.paint(DIM, "/  Worktree audit")
    );
    let count = entries.len();
    if count == 0 {
        println!("\nNo linked worktrees.");
        return;
    }
    let noun = if count == 1 { "worktree" } else { "worktrees" };
    let measured = entries.iter().filter(|e| e.size_kib.is_some()).count();
    let total = entries.iter().filter_map(|e| e.size_kib).sum();
    let disk = match measured {
        0 => "Disk usage unavailable".to_owned(),
        n if n == count => format!("{} on disk", size(total)),
        n => format!("{} measured across {n} of {count}", size(total)),
    };
    let changed = entries.iter().filter(|e| e.changed == Some(true)).count();
    let unknown = entries.iter().filter(|e| e.changed.is_none()).count();
    let partial = entries.iter().filter(|e| e.partial).count();
    println!("{count} linked {noun}  ·  {disk}  ·  {changed} with local changes");
    if unknown > 0 {
        println!("{unknown} with unknown change status");
    }
    if partial > 0 {
        println!("{partial} with incomplete disk scans");
    }

    let n = entries.iter().filter(|e| e.ready).count();
    let external = entries.iter().filter(|e| !e.managed).count();
    ink.heading("Reclaim disk space", if n == 0 { DIM } else { MINT });
    if n == 0 {
        println!("  No worktrees are ready for automatic cleanup.");
    } else {
        let noun = if n == 1 { "worktree" } else { "worktrees" };
        println!(
            "  {}",
            ink.paint(MINT, format!("{n} {noun} ready for cleanup"))
        );
        for entry in entries.iter().filter(|e| e.ready) {
            println!(
                "  {:>10}   {}",
                entry.size_kib.map(size).unwrap_or_else(|| "unknown".into()),
                safe(&entry.name)
            );
        }
        println!("  Preview with roomkey clean --dry-run.");
    }
    let managed = count - external;
    if external == count {
        println!(
            "  {}",
            ink.paint(DIM, "Roomkey does not manage any of these worktrees.")
        );
    } else if external > 0 {
        println!(
            "  {}",
            ink.paint(
                DIM,
                format!(
                    "Roomkey manages {managed} of {count}. It leaves the other {external} alone."
                )
            )
        );
    }
    let review: Vec<_> = entries
        .iter()
        .filter_map(|e| e.attention.as_deref().map(|reason| (e, reason)))
        .collect();
    if !review.is_empty() {
        ink.heading("This needs attention", GOLD);
        println!(
            "  {}",
            ink.paint(
                DIM,
                format!("{:<30}  {:>10}   {}", "Worktree", "Size", "Reason")
            )
        );
        for (entry, reason) in review.iter().take(4) {
            entry.row(ink, reason);
        }
        if review.len() > 4 {
            println!(
                "  {}",
                ink.paint(DIM, format!("+ {} more below", review.len() - 4))
            );
        }
    }
    if measured > 0 {
        breakdown(ink, entries, total);
    }
}

struct Scan {
    status: Result<(Option<String>, String)>,
    items: Vec<Item>,
    size_kib: Option<u64>,
    partial: bool,
}

fn scan(path: &Path) -> Scan {
    let mut ignored = Vec::new();
    let status = changes(path, &mut ignored);
    let found = inspect_ignored(path, ignored);
    let partial = found.is_err();
    let mut items = found.unwrap_or_default();
    let size_kib = measure(path, &mut items).ok();
    items.retain(|i| !i.kind.is_directory() || i.kib >= 1024);
    items.sort_by_key(|a| std::cmp::Reverse(a.kib));
    Scan {
        status,
        items,
        size_kib,
        partial,
    }
}

fn validate(repo: &Repo, tree: &Worktree) -> Result<()> {
    match tree.path.try_exists() {
        Ok(false) => anyhow::bail!(
            "Missing folder. Check for a moved folder or disconnected drive before pruning"
        ),
        Err(_) => anyhow::bail!("Cannot access folder"),
        Ok(true) if tree.locked => anyhow::bail!("Locked"),
        Ok(true) => repo.linked_admin(&tree.path).map(|_| ()),
    }
}

// Only the read-only scans run concurrently. The coordinator owns SQLite,
// validates paths, and runs the original cleanup checks after all scans finish.
fn scans(repo: &Repo, trees: &[Worktree]) -> Vec<Result<Scan>> {
    let mut results: Vec<_> = trees
        .iter()
        .map(|tree| validate(repo, tree).map(|_| None))
        .collect();
    let jobs = Mutex::new(
        trees
            .iter()
            .zip(&mut results)
            .filter_map(|(tree, result)| Some((&tree.path, result.as_mut().ok()?))),
    );
    let limit = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(12)
        .min(trees.len());
    thread::scope(|scope| {
        for _ in 0..limit {
            scope.spawn(|| {
                loop {
                    let job = jobs.lock().unwrap().next();
                    let Some((path, slot)) = job else { break };
                    *slot = Some(scan(path));
                }
            });
        }
    });
    results
        .into_iter()
        .map(|r| r.and_then(|s| s.context("Scan unavailable")))
        .collect()
}

fn inspect(
    repo: &Repo,
    tree: &Worktree,
    room: Option<&Room>,
    base: Option<&str>,
    scan: Result<Scan>,
) -> Entry {
    let mut changed = None;
    let mut size_kib = None;
    let mut items = Vec::new();
    let mut partial = false;
    let mut ready = false;
    let mut attention = if tree.prunable {
        Some("Prunable registration".to_owned())
    } else if tree.locked {
        Some("Locked".to_owned())
    } else if tree.branch.is_none() {
        Some("Detached HEAD".to_owned())
    } else {
        None
    };
    let mut notes = Vec::new();
    let label = if let Some(room) = room {
        let state = if room.state == "active" && room.interrupted() {
            attention = Some("Interrupted session".into());
            "interrupted launcher"
        } else {
            &room.state
        };
        format!("{} ({})", safe(&room.name), safe(state))
    } else {
        "Unmanaged".into()
    };
    let branch = tree
        .branch
        .as_deref()
        .map(|s| s.trim_start_matches("refs/heads/"))
        .unwrap_or("detached HEAD");
    if tree.prunable {
        notes.push("Git marks this registration prunable".into());
    }
    match scan {
        Ok(scan) => {
            match scan.status {
                Ok((local, description)) => {
                    changed = Some(local.is_some());
                    attention = attention.or(local);
                    notes.push(description);
                }
                Err(_) => notes.push("Cannot read changes".into()),
            }
            items = scan.items;
            size_kib = scan.size_kib;
            partial = scan.partial || size_kib.is_none();
            if scan.partial {
                notes.push("Cannot inspect all ignored files".into());
            }
            notes.push(
                size_kib
                    .map(size)
                    .unwrap_or_else(|| "Disk usage unavailable".into()),
            );
        }
        Err(e) => notes.push(e.to_string()),
    }
    if attention.is_none() && changed.is_none() {
        attention = Some("Cannot inspect files".into());
    }
    let recorded = room.map(|r| r.base.as_str());
    if let Some(base) = base.or(recorded) {
        notes.push(
            comparison(repo, tree, base).unwrap_or_else(|_| format!("Cannot compare with {base}")),
        );
    } else {
        notes.push("Choose a comparison with audit --base BRANCH".into())
    }
    if let Some(room) = room
        && room.state == "released"
    {
        let result = match repo.cleanup_check(room) {
            // Git's --ignored=matching includes empty directories. Only the
            // cleanup check determines whether ignored files block removal.
            Ok(())
                if changed == Some(false)
                    && attention.is_none()
                    && !partial
                    && items.is_empty() =>
            {
                ready = true;
                "Ready for cleanup".into()
            }
            Ok(()) => {
                attention = Some("Check again".into());
                "Kept (incomplete or inconsistent scan)".into()
            }
            Err(e) => {
                if let Some(actual) = tree.branch.as_deref()
                    && actual != format!("refs/heads/{}", room.branch())
                {
                    attention = Some("Branch changed".into());
                    notes.push(format!("Expected {}", room.branch()));
                } else if attention.is_none() {
                    attention = Some(
                        if e.is::<crate::rooms::Busy>() {
                            "May be in use"
                        } else {
                            "Cleanup check failed"
                        }
                        .into(),
                    );
                }
                format!("Kept ({e})")
            }
        };
        notes.push(result);
    }
    let mut details = format!(
        "{label}   {}\n  {}\n  {}",
        safe(branch),
        safe(tree.path.display()),
        safe(notes.join(" · "))
    );
    if let Some(tip) = &tree.tip
        && tree.branch.is_none()
        && matches!(tip.len(), 40 | 64)
        && tip.bytes().all(|b| b.is_ascii_hexdigit())
        && commit(repo, tip).as_ref().is_ok_and(|id| id == tip)
        && repo
            .git(&["for-each-ref", "--count=1", "--contains", tip, "refs/heads"])
            .is_ok_and(|s| s.is_empty())
    {
        details.push_str(&format!(
            "\n  To keep this detached commit on a branch, run git branch saved-work {tip}"
        ));
    }
    if let Some(room) = room
        && (room.state == "released" || room.interrupted())
        && room.state != "kept"
        && repo.verify_workspace(room).is_ok()
    {
        details.push_str(&format!(
            "\n  To protect this workspace from cleanup, run roomkey keep {}",
            room.name
        ));
    }
    let name = match room {
        Some(r) => r.name.clone(),
        None if tree.branch.is_none() => tree.path.display().to_string(),
        None => branch.to_owned(),
    };
    Entry {
        name,
        size_kib,
        changed,
        managed: room.is_some(),
        ready,
        attention,
        items,
        partial,
        details,
    }
}

fn linked(repo: &Repo) -> Result<Vec<Worktree>> {
    Ok(worktrees(&repo.main)?.into_iter().skip(1).collect())
}

pub fn report(repo: &Repo, base: Option<&str>) -> Result<()> {
    let trees = linked(repo)?;
    let rooms = repo.rooms()?;
    let main_branch = repo.git(&["symbolic-ref", "--short", "HEAD"]).ok();
    if let Some(base) = base {
        commit(repo, base)?;
    }
    let mut entries = Vec::with_capacity(trees.len());
    for (tree, scan) in trees.iter().zip(scans(repo, &trees)) {
        let room = rooms.iter().find(|room| room.path == tree.path);
        let default = if room.is_none() {
            main_branch.as_deref()
        } else {
            None
        };
        entries.push(inspect(repo, tree, room, base.or(default), scan));
    }
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.size_kib));
    let ink = Ink(std::io::stdout().is_terminal()
        && env::var_os("NO_COLOR").is_none()
        && env::var("TERM").as_deref() != Ok("dumb"));
    summary(&ink, &entries);
    if !entries.is_empty() {
        println!("\n{}", ink.paint(BLUE, "Details"));
        if let Some(base) = base {
            println!(
                "Comparing with {}. Cleanup still uses each workspace’s original base.",
                safe(base)
            );
        } else if let Some(branch) = &main_branch
            && entries.iter().any(|e| !e.managed)
        {
            println!("External worktrees use local {branch} from the permanent checkout.");
        }
        for entry in entries {
            let (title, body) = entry
                .details
                .split_once('\n')
                .unwrap_or((&entry.details, ""));
            println!("\n{}\n{}", ink.paint(LILAC, title), body);
            for item in entry.items {
                println!(
                    "  {}  {}  {}",
                    ink.paint(DIM, format!("{:>10}", size(item.kib))),
                    item.kind.label(),
                    safe(item.path.display())
                );
            }
        }
    }
    for room in &rooms {
        if !trees.iter().any(|tree| tree.path == room.path) {
            println!(
                "{} ({}) | No Git registration | {}. Inspect manually.",
                safe(&room.name),
                safe(&room.state),
                safe(room.path.display())
            );
        }
    }
    if repo.get("root")?.is_some() {
        match repo.root().and_then(|root| Ok(fs::read_dir(root)?)) {
            Ok(entries) => {
                for entry in entries {
                    let path = entry?.path();
                    if path.is_dir()
                        && !trees.iter().any(|t| t.path == path)
                        && !rooms.iter().any(|r| r.path == path)
                    {
                        println!(
                            "Unmanaged | Unregistered directory | {} | left alone",
                            safe(path.display())
                        );
                    }
                }
            }
            Err(e) => println!("Cannot inspect workspace directory. {}", safe(e)),
        }
    }
    println!("\n{}", ink.paint(DIM, "Nothing changed."));
    Ok(())
}
