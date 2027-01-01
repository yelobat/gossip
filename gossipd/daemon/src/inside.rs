//! Whether a program that gives orders to a session was itself started by one.
//! Claude may run programs, and with them it could answer its own questions or
//! allow itself what it has to ask for. No wall: a program of the person's can
//! hide where it came from. It is for Claude to run into, not for an attacker.

use std::net::SocketAddr;

/// The two ends of a connection: theirs and ours.
pub type Ends = (SocketAddr, SocketAddr);

/// Which process of Claude Code started the program at the other end, or the
/// one that started us if there is no connection: one of `sessions`, or another
/// that still runs.
// ponytail: looks through all open files, some 20 ms; only for what the person
// does to a session.
#[cfg(target_os = "linux")]
pub fn started_by(conn: Option<Ends>, sessions: &[u64]) -> Result<Option<u64>, String> {
    let who = match conn {
        Some(ends) => holders(ends),
        None => vec![std::os::unix::process::parent_id()],
    };
    if who.is_empty() {
        return Err("gossip can't tell which program this comes from, so it isn't passed on".into());
    }
    let of = |pid: u32| match sessions.contains(&pid.into()) {
        true => Some(pid.into()),
        false => says(pid).filter(|claude| sessions.contains(claude) || runs(*claude, pid)),
    };
    Ok(who.into_iter().flat_map(above).find_map(of))
}

// ponytail: only Linux tells us, and the switch says so; GetExtendedTcpTable on
// Windows and libproc on macOS would.
#[cfg(not(target_os = "linux"))]
pub fn started_by(_: Option<Ends>, _: &[u64]) -> Result<Option<u64>, String> {
    Ok(None)
}

/// The processes that have the other end of this connection open.
#[cfg(target_os = "linux")]
fn holders((theirs, ours): Ends) -> Vec<u32> {
    let is = |written: &str, end: SocketAddr| address(written).is_some_and(|a| (a.ip(), a.port()) == (end.ip().to_canonical(), end.port()));
    let socket = ["/proc/net/tcp", "/proc/net/tcp6"].iter().filter_map(|f| std::fs::read_to_string(f).ok()).find_map(|all| {
        let inode = |l: &str| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (is(f.get(1)?, theirs) && is(f.get(2)?, ours)).then(|| f.get(9).copied()).flatten().filter(|i| *i != "0").map(str::to_string)
        };
        all.lines().find_map(inode)
    });
    let Some(socket) = socket.map(|i| format!("socket:[{i}]")) else { return vec![] };
    let has = |pid: u32| std::fs::read_dir(format!("/proc/{pid}/fd")).into_iter().flatten().flatten().any(|f| std::fs::read_link(f.path()).is_ok_and(|to| to.as_os_str() == &socket[..]));
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|p| p.file_name().to_str()?.parse().ok()).filter(|pid| has(*pid)).collect()
}

/// `0100007F:1F90`, as Linux writes 127.0.0.1:8080.
#[cfg(target_os = "linux")]
fn address(written: &str) -> Option<SocketAddr> {
    let (ip, port) = written.split_once(':')?;
    let words: Option<Vec<[u8; 4]>> = ip.as_bytes().chunks(8).map(|w| Some(u32::from_str_radix(std::str::from_utf8(w).ok()?, 16).ok()?.to_ne_bytes())).collect();
    let bytes = words?.concat();
    let ip = <[u8; 4]>::try_from(&bytes[..]).map(std::net::IpAddr::from).or_else(|_| <[u8; 16]>::try_from(&bytes[..]).map(std::net::IpAddr::from)).ok()?;
    Some((ip.to_canonical(), u16::from_str_radix(port, 16).ok()?).into())
}

/// What is said of a process after its name, which may have anything in it.
#[cfg(target_os = "linux")]
fn stat(pid: u64, at: usize) -> Option<u64> {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?.rsplit(')').next()?.split_whitespace().nth(at)?.parse().ok()
}

/// Whether `claude`, which `pid` says it was started by, is still there, and its
/// number is not that of something newer.
#[cfg(target_os = "linux")]
fn runs(claude: u64, pid: u32) -> bool {
    // Claude may run our tests, which play the person.
    let tester = if cfg!(test) { "CLAUDE_PID" } else { "GOSSIPD_TEST_CLAUDE" };
    let testing = cfg!(debug_assertions) && std::env::var(tester).is_ok_and(|t| t == claude.to_string());
    !testing && stat(claude, 19).is_some_and(|began| stat(pid.into(), 19).is_some_and(|ours| began <= ours))
}

/// A process, what started it, and so on.
#[cfg(target_os = "linux")]
fn above(pid: u32) -> impl Iterator<Item = u32> {
    let parent = |pid: &u32| stat((*pid).into(), 1).and_then(|p| p.try_into().ok()).filter(|p| *p > 1);
    std::iter::successors(Some(pid), parent).take(1000)
}

/// The process of Claude Code that started it, as it tells its programs: also
/// those that go on without what started them.
#[cfg(target_os = "linux")]
fn says(pid: u32) -> Option<u64> {
    let all = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    let said = all.split(|b| *b == 0).find_map(|v| v.strip_prefix(b"CLAUDE_PID="))?;
    std::str::from_utf8(said).ok()?.parse().ok()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::process::{Command, Stdio};

    #[test]
    fn who_is_at_the_other_end() {
        for at in ["127.0.0.1:0", "[::1]:0"] {
            let Ok(here) = TcpListener::bind(at) else { continue };
            let theirs = TcpStream::connect(here.local_addr().unwrap()).unwrap();
            let ends = (theirs.local_addr().unwrap(), here.local_addr().unwrap());
            let me = std::process::id();
            assert_eq!(holders(ends), [me]);
            assert_eq!(started_by(Some(ends), &[7, me.into()]), Ok(Some(me.into())));
            let parent = u64::from(std::os::unix::process::parent_id());
            assert_eq!(started_by(Some(ends), &[parent]), Ok(Some(parent)));
            // Somebody else's with the same two ports is not it.
            let other = SocketAddr::new("127.0.0.3".parse().unwrap(), ends.0.port());
            assert!(holders((other, ends.1)).is_empty());
            let (_held, _) = here.accept().unwrap();
            drop(theirs);
            assert!(started_by(Some(ends), &[me.into()]).is_err());
        }
        assert_eq!(address("0100007F:1F90"), Some("127.0.0.1:8080".parse().unwrap()));
        assert_eq!(address("0000000000000000FFFF00000100007F:0001"), Some("127.0.0.1:1".parse().unwrap()));
    }

    #[test]
    fn a_program_says_which_claude_it_is_of() {
        let sleep = |claude: u32| Command::new("sleep").arg("20").env("CLAUDE_PID", claude.to_string()).stdin(Stdio::null()).spawn().unwrap();
        // It has that a moment after it is there.
        let said = |pid: u32| (0..200).find_map(|_| says(pid).or_else(|| (std::thread::sleep(std::time::Duration::from_millis(10)), None).1));
        let mut first = sleep(std::process::id());
        assert!(above(first.id()).any(|p| p == std::process::id()));
        assert_eq!(said(first.id()), Some(std::process::id().into()));
        assert!(runs(std::process::id().into(), first.id()));
        // Began later than what is said to be of it: another has that number now.
        std::thread::sleep(std::time::Duration::from_millis(30));
        let mut second = sleep(first.id());
        assert!(runs(first.id().into(), second.id()) && !runs(second.id().into(), first.id()));
        for c in [&mut first, &mut second] {
            c.kill().unwrap();
            c.wait().unwrap();
        }
        assert!(!runs(first.id().into(), std::process::id()));
    }
}
