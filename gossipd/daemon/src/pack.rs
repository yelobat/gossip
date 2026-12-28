//! Packages: a folder as one `.tar.gz`, what is inside one, and unpacking it
//! without ever writing outside its own new folder.

use std::cell::Cell;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use flate2::{read::MultiGzDecoder, write::GzEncoder, Compression};
use tar::{Archive, Builder, EntryType, Header};

pub const LIMITS: Limits = Limits { entries: 100_000, bytes: 20 << 30 };

/// The most that is unpacked from one package.
pub struct Limits {
    pub entries: u64,
    pub bytes: u64,
}

#[derive(Debug, serde::Serialize)]
pub struct Packed {
    pub path: PathBuf,
    pub files: u64,
    pub size: u64,
}

/// What is inside a package, read from the package itself.
#[derive(Debug, Default, serde::Serialize)]
pub struct Inside {
    pub files: u64,
    pub size: u64,
    pub programs: u64,
    pub links: u64,
    /// Some of it, programs and links first.
    pub first: Vec<Item>,
    /// The folder that all of it is in, if it is; not in the names above.
    pub top: Option<String>,
}

#[derive(Debug, serde::Serialize)]
pub struct Item {
    pub name: String,
    pub size: u64,
    pub program: bool,
    /// Where a link leads.
    pub to: Option<String>,
}

/// The name of a package without its ending, or None.
pub fn folder_of(name: &str) -> Option<&str> {
    name.strip_suffix(".tar.gz").or_else(|| name.strip_suffix(".tgz")).filter(|n| !n.is_empty())
}

pub fn is_package(name: &str, collection: bool) -> bool {
    !collection && folder_of(name).is_some()
}

/// All in `dir`. `ignored`: without what `.gitignore` names there, and `.git`.
fn walk(dir: &Path, ignored: bool) -> ignore::Walk {
    ignore::WalkBuilder::new(dir)
        .standard_filters(false)
        .git_ignore(ignored)
        .git_exclude(ignored)
        .parents(ignored)
        .require_git(false)
        .follow_links(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(move |e| !(ignored && e.depth() > 0 && e.file_name() == ".git"))
        .build()
}

/// How many files a package of `dir` would have, and how large they are.
fn measure(dir: &Path, ignored: bool) -> Result<(u64, u64), String> {
    let mut sum = (0, 0);
    for e in walk(dir, ignored) {
        let e = e.map_err(|e| e.to_string())?;
        let m = e.metadata().map_err(|e| e.to_string())?;
        if m.is_file() || m.is_symlink() {
            sum = (sum.0 + 1, sum.1 + if m.is_file() { m.len() } else { 0 });
        }
    }
    Ok(sum)
}

/// What a person sees before they pack `dir`; `kept` is what is left without
/// what `.gitignore` names.
#[derive(serde::Serialize)]
pub struct About {
    name: String,
    files: u64,
    size: u64,
    kept: Kept,
}

#[derive(serde::Serialize)]
struct Kept {
    files: u64,
    size: u64,
}

pub fn about(dir: &Path) -> Result<About, String> {
    let dir = dir.canonicalize().map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let name = dir.file_name().map_or_else(|| "/".into(), |n| n.to_string_lossy().into_owned());
    let ((files, size), kept) = (measure(&dir, false)?, measure(&dir, true)?);
    Ok(About { name, files, size, kept: Kept { files: kept.0, size: kept.1 } })
}

/// Make `NAME.tar.gz` in the folder `into` from the folder `dir` called NAME.
/// `tell` hears how many bytes were read, again and again.
pub fn pack(dir: &Path, into: &Path, ignored: bool, mut tell: impl FnMut(u64)) -> Result<Packed, String> {
    let dir = dir.canonicalize().map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    if !dir.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    let name = dir.file_name().ok_or("this folder has no name")?;
    let path = into.join(format!("{}.tar.gz", name.to_string_lossy()));
    let out = File::create_new(&path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let write = || {
        // Five times as fast as the usual 6, and hardly larger.
        let mut tar = Builder::new(GzEncoder::new(BufWriter::new(out), Compression::new(2)));
        let mut files = 0;
        for e in walk(&dir, ignored) {
            let e = e.map_err(|e| e.to_string())?;
            let at = Path::new(name).join(e.path().strip_prefix(&dir).unwrap_or(e.path()));
            files += add(&mut tar, e.path(), &at, &mut tell).map_err(|why| format!("cannot pack {}: {why}", e.path().display()))?;
        }
        tar.into_inner().and_then(|z| z.finish()).and_then(|mut f| f.flush()).map_err(|e| e.to_string())?;
        Ok(files)
    };
    let done = write().and_then(|files| Ok((files, fs::metadata(&path).map_err(|e| e.to_string())?.len())));
    if done.is_err() {
        fs::remove_file(&path).ok();
    }
    done.map(|(files, size)| Packed { path, files, size })
}

fn add(tar: &mut Builder<impl Write>, from: &Path, at: &Path, tell: &mut dyn FnMut(u64)) -> io::Result<u64> {
    let meta = fs::symlink_metadata(from)?;
    let mut h = Header::new_gnu();
    h.set_metadata(&meta);
    // Who they are here is nobody's business there.
    (h.set_uid(0), h.set_gid(0));
    if meta.is_dir() {
        tar.append_data(&mut h, at, io::empty())?;
        return Ok(0);
    } else if meta.is_symlink() {
        h.set_size(0);
        tar.append_link(&mut h, at, fs::read_link(from)?)?;
    } else if meta.is_file() {
        append(tar, &mut h, at, Told(File::open(from)?, tell))?;
    } else {
        return Ok(0); // a socket, or something like it
    }
    Ok(1)
}

/// The header says how much comes, before it comes.
fn append(tar: &mut Builder<impl Write>, h: &mut Header, at: &Path, from: impl Read) -> io::Result<()> {
    let mut from = from.take(h.size()?);
    tar.append_data(h, at, &mut from)?;
    match from.limit() {
        0 => Ok(()),
        _ => Err(io::Error::other("it changed while it was being packed")),
    }
}

struct Told<'a, R>(R, &'a mut dyn FnMut(u64));

impl<R: Read> Read for Told<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        (self.1)(n as u64);
        Ok(n)
    }
}

/// Reads no more than is `left`, which others may set again.
struct Rationed<R>(R, Rc<Cell<u64>>);

impl<R: Read> Read for Rationed<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.1.get();
        if left == 0 && !buf.is_empty() {
            return Err(io::Error::other("it is too large"));
        }
        let most = buf.len().min(left.try_into().unwrap_or(usize::MAX));
        let n = self.0.read(&mut buf[..most])?;
        self.1.set(left - n as u64);
        Ok(n)
    }
}

enum What<'a> {
    Folder,
    File { program: bool, read: &'a mut dyn Read },
    Link(String),
    /// Why it can't be unpacked.
    Not(&'static str),
}

/// So long may a name be, or where a link leads; and all of them together,
/// as some are kept until the end.
const NAME: usize = 4096;
const NAMES: usize = 32 << 20;

/// Go through a package. `visit` hears the name of each, cleaned and safe
/// except for `What::Not`, and when it was changed.
fn each(package: impl Read, limits: &Limits, mut visit: impl FnMut(&str, SystemTime, What) -> io::Result<()>) -> Result<(), String> {
    // Between files the tar reader keeps what it reads (long names) in
    // memory, so there it gets this much and no more.
    const BETWEEN: u64 = 1 << 20;
    let bad = |e: io::Error| format!("cannot unpack it: {e}");
    let ration = Rc::new(Cell::new(BETWEEN));
    let mut tar = Archive::new(Rationed(MultiGzDecoder::new(package), ration.clone()));
    let bytes = Rc::new(Cell::new(limits.bytes));
    let (mut n, mut names, mut entries) = (0, 0, tar.entries().map_err(bad)?);
    loop {
        ration.set(BETWEEN);
        let Some(e) = entries.next() else { break };
        let e = e.map_err(bad)?;
        n += 1;
        if n > limits.entries {
            return Err(format!("more than {} files and folders are in it", limits.entries));
        }
        // A note about all that follows, as git writes one.
        if e.header().entry_type() == EntryType::XGlobalHeader {
            continue;
        }
        let leads = e.link_name_bytes().map_or(0, |l| l.len());
        names += e.path_bytes().len() + leads;
        if names > NAMES {
            return Err("the names in it are too long".into());
        }
        ration.set(u64::MAX);
        let name = String::from_utf8_lossy(&e.path_bytes()).into_owned();
        let clean = name.split('/').filter(|p| !matches!(*p, "" | ".")).collect::<Vec<_>>().join("/");
        let h = e.header();
        let at = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(h.mtime().unwrap_or(0)));
        let at = at.unwrap_or(SystemTime::UNIX_EPOCH);
        let (kind, program) = (h.entry_type(), h.mode().unwrap_or(0) & 0o111 != 0);
        let to = e.link_name_bytes().map(|l| String::from_utf8_lossy(&l).into_owned());
        // What a file says it holds may not be what comes out: count that.
        let mut read = Rationed(e, bytes.clone());
        let what = match kind {
            EntryType::Directory if clean.is_empty() => continue,
            // No disk takes more than 255 between two slashes.
            _ if name.len().max(leads) > NAME || clean.split('/').any(|p| p.len() > 255) => What::Not("its name is too long"),
            _ if crate::blob::safe_rel(&clean).is_none() => What::Not("it can't have that name here"),
            EntryType::Directory => What::Folder,
            EntryType::Regular | EntryType::Continuous | EntryType::GNUSparse => What::File { program, read: &mut read },
            EntryType::Symlink => What::Link(to.unwrap_or_default()),
            EntryType::Link => What::Not("a hard link"),
            _ => What::Not("neither a file nor a folder"),
        };
        let name = if let What::Not(_) = what { &name } else { &clean };
        visit(name, at, what).map_err(bad)?;
        // One byte more than allowed is not read, but none less may be fine.
        if bytes.get() > 0 {
            io::copy(&mut read, &mut io::sink()).map_err(bad)?;
        }
    }
    // To the end, where it says whether all of it was right.
    ration.set(BETWEEN);
    io::copy(&mut tar.into_inner(), &mut io::sink()).map_err(bad)?;
    match n {
        0 => Err("nothing is in it".into()),
        _ => Ok(()),
    }
}

pub fn look(package: impl Read, limits: &Limits) -> Result<Inside, String> {
    const SHOWN: usize = 200;
    let mut inside = Inside::default();
    let mut plain = Vec::new();
    let (mut top, mut one) = (None::<String>, true);
    each(package, limits, |name, _, what| {
        let (first, more) = name.split_once('/').map_or((name, false), |(f, _)| (f, true));
        let folder = matches!(what, What::Folder);
        let mut item = Item { name: name.chars().take(300).collect(), size: 0, program: false, to: None };
        match what {
            What::Not(_) => return Ok(()),
            What::Folder => {}
            What::File { program, read } => {
                item.size = io::copy(read, &mut io::sink())?;
                item.program = program;
                inside.programs += program as u64;
            }
            What::Link(to) => {
                item.to = Some(to.chars().take(300).collect());
                inside.links += 1;
            }
        }
        one &= (more || folder) && top.get_or_insert_with(|| first.into()) == first;
        if folder {
            return Ok(());
        }
        inside.files += 1;
        inside.size += item.size;
        let list = if item.program || item.to.is_some() { &mut inside.first } else { &mut plain };
        if list.len() < SHOWN {
            list.push(item);
        }
        Ok(())
    })?;
    inside.first.append(&mut plain);
    inside.first.truncate(SHOWN);
    inside.top = top.filter(|_| one);
    for item in &mut inside.first {
        item.name = below(&inside.top, &item.name).into();
    }
    Ok(inside)
}

/// `name` without the folder that everything is in.
fn below<'a>(top: &Option<String>, name: &'a str) -> &'a str {
    top.as_ref().and_then(|t| name.strip_prefix(t.as_str())?.strip_prefix('/')).unwrap_or(name)
}

/// Unpack what `open` gives into `into`, a new, empty folder. One folder at
/// the top of the package becomes that folder. Returns what was left out, and
/// why. If it can't be done, `into` is gone again.
pub fn unpack<R: Read>(open: impl Fn() -> io::Result<R>, into: &Path, limits: &Limits) -> Result<Vec<String>, String> {
    let done = try_unpack(open, into, limits);
    if done.is_err() {
        fs::remove_dir_all(into).ok();
    }
    done
}

fn try_unpack<R: Read>(open: impl Fn() -> io::Result<R>, into: &Path, limits: &Limits) -> Result<Vec<String>, String> {
    let open = || open().map_err(|e| e.to_string());
    let top = look(open()?, limits)?.top;
    let mut left_out = Vec::new();
    let mut leave = |name: &str, why: &str| match left_out.len() {
        0..=99 => left_out.push(format!("{}: {why}", name.chars().take(300).collect::<String>())),
        100 => left_out.push("and more".into()),
        _ => {}
    };
    let (mut folders, mut links) = (Vec::new(), Vec::new());
    each(open()?, limits, |name, changed, what| {
        if top.as_deref() == Some(name) {
            return Ok(());
        }
        let at = into.join(below(&top, name));
        match what {
            What::Not(why) => leave(name, why),
            What::Folder => match fs::create_dir_all(&at) {
                Ok(()) => folders.push((at, changed)),
                Err(e) if taken(&e) => leave(name, "a file has that name"),
                Err(e) => return Err(e),
            },
            What::File { program, read } => {
                match at.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| create(&at, program)) {
                    Ok(mut f) => {
                        io::copy(read, &mut f)?;
                        f.set_modified(changed).ok();
                    }
                    Err(e) if taken(&e) => leave(name, "something else has that name"),
                    Err(e) => return Err(e),
                }
            }
            // Not even looked at: on Windows it may be on another computer.
            What::Link(to) if rooted(&to) => leave(name, OUT),
            What::Link(to) => links.push((at, to, name.to_string())),
        }
        Ok(())
    })?;
    // Links come last, their folders before the first of them: so nothing is
    // ever written through one.
    for (at, ..) in &links {
        at.parent().map_or(Ok(()), fs::create_dir_all).ok();
    }
    links.retain(|(at, to, name)| match link(to, at) {
        Ok(()) => true,
        Err(e) => {
            leave(name, &e.to_string());
            false
        }
    });
    // One that leads out may do so through others, so ask where each ends;
    // and without one, others may end nowhere.
    let home = into.canonicalize().map_err(|e| e.to_string())?;
    loop {
        let before = links.len();
        links.retain(|(at, _, name)| {
            let stays = at.canonicalize().is_ok_and(|end| end.starts_with(&home));
            if !stays {
                fs::remove_file(at).or_else(|_| fs::remove_dir(at)).ok();
                leave(name, OUT);
            }
            stays
        });
        if links.len() == before {
            break;
        }
    }
    for (at, changed) in folders {
        // Not on Windows, where a folder can't be opened like this.
        File::open(at).and_then(|f| f.set_modified(changed)).ok();
    }
    Ok(left_out)
}

const OUT: &str = "it leads out of the package, or nowhere";

/// Whether a link names a place by itself, not one as seen from the link.
fn rooted(to: &str) -> bool {
    matches!(Path::new(to).components().next(), Some(Component::Prefix(_) | Component::RootDir))
}

/// Whether something is in the way. Where a file is in the place of a folder,
/// Windows says that it can't find the path.
fn taken(e: &io::Error) -> bool {
    use io::ErrorKind::{AlreadyExists, NotADirectory, NotFound};
    matches!(e.kind(), AlreadyExists | NotADirectory) || cfg!(windows) && e.kind() == NotFound
}

fn create(at: &Path, program: bool) -> io::Result<File> {
    let mut o = fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, if program { 0o777 } else { 0o666 });
    let _ = program;
    o.write(true).create_new(true).open(at)
}

#[cfg(unix)]
fn link(to: &str, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(to, at)
}

#[cfg(windows)]
fn link(to: &str, at: &Path) -> io::Result<()> {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    let to = to.replace('/', "\\");
    let folder = at.parent().is_some_and(|p| p.join(&to).is_dir());
    if folder { symlink_dir(to, at) } else { symlink_file(to, at) }
}

#[cfg(test)]
#[path = "pack_tests.rs"]
mod tests;
