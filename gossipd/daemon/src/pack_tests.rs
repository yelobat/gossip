use super::*;
use tar::{EntryType, Header};

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}
fn dir(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("gossip-pack-{name}-{}", std::process::id()));
    fs::remove_dir_all(&d).ok();
    fs::create_dir_all(&d).unwrap();
    Dir(d)
}

/// A package with these in it, whatever their names: (kind, name, where a link leads or what a file says).
fn made(what: &[(EntryType, &str, &str)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (kind, name, more) in what {
        let mut h = Header::new_gnu();
        h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
        h.set_entry_type(*kind);
        h.set_mode(0o4755);
        let data = if kind.is_file() { more.as_bytes() } else { b"" };
        if !kind.is_file() {
            h.as_old_mut().linkname[..more.len()].copy_from_slice(more.as_bytes());
        }
        h.set_size(data.len() as u64);
        h.set_cksum();
        tar.append(&h, data).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}
const FILE: EntryType = EntryType::Regular;
const LINK: EntryType = EntryType::Symlink;

/// Everything below `d`, links as `name -> where`.
fn all(d: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in fs::read_dir(d).unwrap().map(Result::unwrap) {
        let name = e.file_name().to_string_lossy().into_owned();
        let kind = e.file_type().unwrap();
        if kind.is_symlink() {
            out.push(format!("{name} -> {}", fs::read_link(e.path()).unwrap().display()));
        } else if kind.is_dir() {
            out.push(format!("{name}/"));
            out.extend(all(&e.path()).into_iter().map(|n| format!("{name}/{n}")));
        } else {
            out.push(name);
        }
    }
    out.sort();
    out
}

const SMALL: Limits = Limits { entries: 50, bytes: 100_000 };

/// Unpacks into a new folder beside others: what is there then, what was left
/// out, and that nothing else changed.
#[track_caller]
fn unpacked(name: &str, package: &[u8]) -> Result<(Vec<String>, Vec<String>), String> {
    let d = dir(name);
    fs::write(d.0.join("mine"), "mine").unwrap();
    let into = d.0.join("new");
    fs::create_dir(&into).unwrap();
    let r = unpack(|| Ok(package), &into, &SMALL);
    let there = if into.exists() { all(&into) } else { vec!["gone".into()] };
    let mut beside = all(&d.0);
    beside.retain(|n| !n.starts_with("new"));
    assert_eq!(beside, ["mine"], "{name}: something was written outside");
    assert_eq!(fs::read_to_string(d.0.join("mine")).unwrap(), "mine", "{name}");
    match r {
        Ok(left_out) => Ok((there, left_out)),
        Err(e) => {
            assert_eq!(there, ["gone"], "{name}: half of it stays after: {e}");
            Err(e)
        }
    }
}

#[test]
fn nothing_is_written_outside_the_new_folder() {
    let abs = std::env::temp_dir().join(format!("gossip-abs-{}", std::process::id()));
    let abs = abs.to_str().unwrap();
    for (name, bad) in [
        ("up", vec![(FILE, "../mine", "x"), (FILE, "../x", "x")]),
        ("over", vec![(FILE, "a/../../x", "x")]),
        ("absolute", vec![(FILE, abs, "x")]),
        ("through-a-link", vec![(LINK, "a", ".."), (FILE, "a/x", "x")]),
        ("link-in-a-link", vec![(LINK, "a", ".."), (LINK, "a/x", "good")]),
        ("over-a-link", vec![(LINK, "a", "../mine"), (FILE, "a", "x")]),
        ("hard-link", vec![(EntryType::Link, "a", "../mine"), (FILE, "a", "x")]),
    ] {
        let mut what = vec![(FILE, "good", "good")];
        what.extend(bad);
        let (there, _) = unpacked(name, &made(&what)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(there.contains(&"good".to_string()), "{name}: {there:?}");
        assert!(!there.iter().any(|n| n.contains("->")), "{name}: {there:?}");
        assert!(!Path::new(abs).exists(), "{name}");
    }
}

#[test]
fn a_link_with_a_place_of_its_own_is_rooted() {
    for (to, is) in [("/etc", true), ("//far/away", true), ("a/b", false), ("../a", false), ("", false), ("\\\\far\\away", cfg!(windows)), ("C:x", cfg!(windows))] {
        assert_eq!(rooted(to), is, "{to}");
    }
}

/// Each of two may look harmless: `a` leads to `s`, and `a/../..` looks as if
/// it stayed inside.
#[test]
#[cfg(unix)]
fn links_that_lead_out_are_left_out() {
    let p = made(&[(FILE, "s/x", "x"), (LINK, "p/q/a", "../../s"), (LINK, "p/q/b", "a/../.."), (LINK, "c", "p/q/b/mine"),
                   (LINK, "d", "/etc"), (LINK, "e", "nowhere"), (LINK, "f", "f"), (LINK, "ok", "s/x")]);
    let (there, left) = unpacked("links", &p).unwrap();
    assert_eq!(there, ["ok -> s/x", "p/", "p/q/", "p/q/a -> ../../s", "s/", "s/x"]);
    for name in ["p/q/b", "c", "d", "e", "f"] {
        assert!(left.iter().any(|l| l.starts_with(&format!("{name}: "))), "{name} isn't in {left:?}");
    }
}

#[test]
fn only_files_folders_and_links_come_out() {
    let p = made(&[(EntryType::Fifo, "fifo", ""), (EntryType::Char, "dev", ""), (EntryType::Block, "disk", ""), (FILE, "x", "x"), (FILE, "x", "again")]);
    let (there, left) = unpacked("kinds", &p).unwrap();
    assert_eq!(there, ["x"]);
    assert_eq!(left.len(), 4, "{left:?}");
}

#[test]
fn too_much_stops_early_and_leaves_nothing() {
    let names: Vec<String> = (0..60).map(|i| format!("f{i}")).collect();
    let many: Vec<_> = names.iter().map(|n| (FILE, n.as_str(), "")).collect();
    assert!(unpacked("many", &made(&many)).unwrap_err().contains("50"));
    let big = "0".repeat(60_000);
    let e = unpacked("big", &made(&[(FILE, "a", &big), (FILE, "b", &big)])).unwrap_err();
    assert!(e.contains("too large"), "{e}");
    // A name of many megabytes, which the reader would keep in memory.
    let long = "n".repeat(30_000_000);
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut h = Header::new_gnu();
    h.set_entry_type(EntryType::GNULongName);
    h.set_size(long.len() as u64);
    h.set_cksum();
    tar.append(&h, long.as_bytes()).unwrap();
    let e = unpacked("long-name", &tar.into_inner().unwrap().finish().unwrap()).unwrap_err();
    assert!(e.contains("too large"), "{e}");
}

/// With names longer than a header holds: (kind, name, where it leads).
fn long(what: &[(EntryType, String, String)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (kind, name, to) in what {
        let mut h = Header::new_gnu();
        h.set_entry_type(*kind);
        h.set_mode(0o644);
        h.set_size(0);
        match *kind {
            LINK => tar.append_link(&mut h, name, to).unwrap(),
            _ => tar.append_data(&mut h, name, &b""[..]).unwrap(),
        }
    }
    tar.into_inner().unwrap().finish().unwrap()
}

/// A link's name and target are kept until the end, and compress to nothing.
#[test]
fn long_names_do_not_fill_the_memory() {
    let one = long(&[(FILE, "x".into(), "".into()), (LINK, "far".into(), "t/".repeat(4000)), (FILE, "n/".repeat(4000) + "n", "".into())]);
    let (there, left) = unpacked("one-long", &one).unwrap();
    assert_eq!(there, ["x"]);
    assert!(left.len() == 2 && left.iter().all(|l| l.contains("too long") && l.len() < 1300), "{left:?}");
    assert!(look(&one[..], &SMALL).unwrap().top.is_none());

    let many: Vec<_> = (0..12_000).map(|i| (LINK, format!("l{i}"), "t".repeat(4000))).collect();
    let many = long(&many);
    assert!(many.len() < 2_000_000, "{}", many.len());
    let e = look(&many[..], &LIMITS).unwrap_err();
    assert!(e.contains("names"), "{e}");
}

/// Some programs put a note about all of it in front, which is no file.
#[test]
fn a_note_for_all_of_it_is_no_file() {
    let p = made(&[(EntryType::XGlobalHeader, "pax_global_header", ""), (FILE, "release/x", "x")]);
    assert_eq!(unpacked("note", &p).unwrap(), (vec!["x".to_string()], vec![]));
    assert_eq!(look(&p[..], &SMALL).unwrap().top.as_deref(), Some("release"));
}

/// Such as `BUILD` and `build/x`, where capitals don't count.
#[test]
fn a_file_in_the_place_of_a_folder_is_not_the_end() {
    let p = made(&[(FILE, "x", "x"), (EntryType::Directory, "x/y", ""), (FILE, "x/z", "z"), (FILE, "last", "")]);
    let (there, left) = unpacked("clash", &p).unwrap();
    assert_eq!(there, ["last", "x"]);
    assert_eq!(left.len(), 2, "{left:?}");
}

#[test]
fn a_broken_package_leaves_nothing() {
    let whole = made(&[(FILE, "a", &"some words ".repeat(900)), (FILE, "b", "b")]);
    for cut in [0, 1, 10, 40, whole.len() / 2, whole.len() - 9] {
        assert!(unpacked("cut", &whole[..cut]).is_err(), "cut at {cut} of {}", whole.len());
    }
    assert!(unpacked("text", b"not a package at all").is_err());
}

#[test]
fn one_folder_at_the_top_becomes_the_new_folder() {
    let one = made(&[(EntryType::Directory, "./", ""), (EntryType::Directory, "./release/", ""), (FILE, "./release/bin/start", "x"), (FILE, "release/readme", "x")]);
    assert_eq!(unpacked("one", &one).unwrap().0, ["bin/", "bin/start", "readme"]);
    let two = made(&[(FILE, "release/start", "x"), (FILE, "readme", "x")]);
    assert_eq!(unpacked("two", &two).unwrap().0, ["readme", "release/", "release/start"]);
    // A single file is not a folder.
    assert_eq!(unpacked("file", &made(&[(FILE, "readme", "x")])).unwrap().0, ["readme"]);
}

#[test]
#[cfg(unix)]
fn a_folder_comes_out_as_it_went_in() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let d = dir("round");
    let from = d.0.join("release");
    fs::create_dir_all(from.join("bin")).unwrap();
    fs::create_dir_all(from.join("empty/er")).unwrap();
    let long = format!("{}/{}", "d".repeat(120), "ünï".repeat(40));
    fs::create_dir_all(from.join("d".repeat(120))).unwrap();
    fs::write(from.join(&long), "long").unwrap();
    fs::write(from.join("bin/start"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(from.join("bin/start"), fs::Permissions::from_mode(0o4755)).unwrap();
    fs::write(from.join("notes"), "n").unwrap();
    symlink("bin/start", from.join("go")).unwrap();
    symlink("bin", from.join("programs")).unwrap();
    let then = SystemTime::UNIX_EPOCH + Duration::from_secs(1_500_000_000);
    for f in ["notes", "empty/er", "bin"] {
        File::open(from.join(f)).unwrap().set_modified(then).unwrap();
    }
    let before = all(&from);

    let p = pack(&from, &d.0, false, |_| ()).unwrap();
    assert_eq!(p.path, d.0.join("release.tar.gz"));
    assert_eq!((p.files, p.size), (5, fs::metadata(&p.path).unwrap().len()));
    let inside = look(File::open(&p.path).unwrap(), &SMALL).unwrap();
    assert_eq!((inside.files, inside.programs, inside.links), (5, 1, 2));
    assert_eq!(inside.first.iter().find(|i| i.name == "go").unwrap().to.as_deref(), Some("bin/start"));

    let into = d.0.join("new");
    fs::create_dir(&into).unwrap();
    let left_out = unpack(|| File::open(&p.path), &into, &SMALL).unwrap();
    assert_eq!((all(&into), left_out), (before, vec![]));
    let mode = |f: &str| fs::metadata(into.join(f)).unwrap().permissions().mode() & 0o7777;
    assert_eq!((mode("bin/start") & 0o7100, mode("notes") & 0o7111), (0o100, 0));
    for f in ["notes", "empty/er", "bin"] {
        assert_eq!(fs::metadata(into.join(f)).unwrap().modified().unwrap(), then, "{f}");
    }
}

#[test]
fn what_gitignore_names_can_stay_behind() {
    let d = dir("ignored");
    let from = d.0.join("app");
    for f in ["src/main", "target/big", "a.log", "deep/target/x", "deep/keep.log", ".hidden", ".git/config"] {
        fs::create_dir_all(from.join(f).parent().unwrap()).unwrap();
        fs::write(from.join(f), "x").unwrap();
    }
    fs::write(from.join(".gitignore"), "target/\n*.log\n").unwrap();
    fs::write(from.join("deep/.gitignore"), "!keep.log\n").unwrap();
    assert_eq!(measure(&from, false).unwrap(), (9, 31));
    assert_eq!(measure(&from, true).unwrap(), (5, 27));
    let p = pack(&from, &d.0, true, |_| ()).unwrap();
    let into = d.0.join("new");
    fs::create_dir(&into).unwrap();
    unpack(|| File::open(&p.path), &into, &SMALL).unwrap();
    assert_eq!(all(&into), [".gitignore", ".hidden", "deep/", "deep/.gitignore", "deep/keep.log", "src/", "src/main"]);
}

/// The header says how long a file is before the file itself comes.
#[test]
fn a_file_that_shrinks_while_it_is_packed_is_said() {
    let mut out = tar::Builder::new(Vec::new());
    let mut h = Header::new_gnu();
    h.set_size(10);
    let e = append(&mut out, &mut h, Path::new("a"), &b"short"[..]).unwrap_err();
    assert!(e.to_string().contains("changed"), "{e}");
    h.set_size(3);
    append(&mut out, &mut h, Path::new("b"), &b"longer"[..]).unwrap();
}

#[test]
fn what_cannot_be_packed_is_said_and_leaves_nothing() {
    let d = dir("cannot");
    assert!(pack(&d.0.join("nowhere"), &d.0, false, |_| ()).is_err());
    fs::write(d.0.join("file"), "x").unwrap();
    assert!(pack(&d.0.join("file"), &d.0, false, |_| ()).unwrap_err().contains("not a folder"));
    assert_eq!(all(&d.0), ["file"]);
}
