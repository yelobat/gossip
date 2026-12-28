//! File names as people type, paste and drop them.

use std::path::{Path, PathBuf};

/// The absolute path meant by `s`: with ~, relative, quoted, or a file: URL,
/// as terminals paste a dropped file.
pub fn expand(s: &str) -> PathBuf {
    let s = s.trim();
    let quoted = s.len() > 1 && (s.starts_with('\'') && s.ends_with('\'') || s.starts_with('"') && s.ends_with('"'));
    let s = if quoted { &s[1..s.len() - 1] } else { s };
    let s = match s.strip_prefix("file://") {
        Some(url) => percent_decode(url),
        // A shell-style escaped space, but not a Windows separator.
        None if cfg!(unix) && !Path::new(s).exists() => s.replace("\\ ", " "),
        None => s.to_string(),
    };
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default();
    let path = match s.strip_prefix('~') {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with(['/', '\\'])) => {
            Path::new(&home).join(rest.trim_start_matches(['/', '\\']))
        }
        _ => PathBuf::from(&s),
    };
    std::path::absolute(&path).unwrap_or(path)
}

fn percent_decode(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Something pasted that is a file on this computer, rather than text.
pub fn dropped(s: &str) -> Option<PathBuf> {
    let one = s.trim();
    let looks = one.starts_with(['/', '\'', '"']) || one.starts_with("~/") || one.starts_with("file://") || one.get(1..3) == Some(":\\");
    let path = expand(one);
    (looks && !one.contains('\n') && path.is_absolute() && path.components().count() > 1 && path.exists()).then_some(path)
}

pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}

/// What the half-typed path `s` could go on to: folders first, by name.
/// Hidden files only once a dot is typed.
pub fn complete(s: &str) -> Vec<Entry> {
    let (dir, part) = split(s);
    let wanted = part.to_lowercase();
    let mut found: Vec<Entry> = std::fs::read_dir(expand(if dir.is_empty() { "." } else { dir }))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let show = name.to_lowercase().starts_with(&wanted) && (wanted.starts_with('.') || !name.starts_with('.'));
            let meta = show.then(|| std::fs::metadata(e.path()).ok()).flatten()?;
            Some(Entry { name, dir: meta.is_dir(), size: meta.len() })
        })
        .collect();
    found.sort_by_key(|e| (!e.dir, e.name.to_lowercase()));
    found
}

/// The folder part of `s`, with its slash, and the rest.
pub fn split(s: &str) -> (&str, &str) {
    s.split_at(s.rfind(if cfg!(windows) { ['/', '\\'] } else { ['/', '/'] }).map_or(0, |i| i + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_how_paths_get_pasted() {
        let dir = std::env::temp_dir().join(format!("gossip-paths-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Sub")).unwrap();
        let file = dir.join("my file.txt");
        std::fs::write(&file, "x").unwrap();
        std::fs::write(dir.join(".hidden"), "x").unwrap();
        let p = file.to_str().unwrap();
        for s in [p.to_string(), format!("'{p}'"), format!("file://{}", p.replace(' ', "%20")), format!(" {p}\n")] {
            assert_eq!(dropped(&s).as_deref(), Some(file.as_path()), "{s:?}");
        }
        #[cfg(unix)]
        assert_eq!(dropped(&p.replace(' ', "\\ ")).as_deref(), Some(file.as_path()));
        for text in ["hello", "/", "/help", "~", "/no/such/file", "a/b"] {
            assert_eq!(dropped(text), None, "{text:?}");
        }
        let names = |s: &str| complete(s).into_iter().map(|e| (e.name, e.dir)).collect::<Vec<_>>();
        let d = format!("{}/", dir.display());
        assert_eq!(names(&d), [("Sub".into(), true), ("my file.txt".into(), false)]);
        assert_eq!(names(&format!("{d}MY")), [("my file.txt".into(), false)]);
        assert_eq!(names(&format!("{d}.")), [(".hidden".into(), false)]);
        assert!(names("/no/such/folder/").is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
