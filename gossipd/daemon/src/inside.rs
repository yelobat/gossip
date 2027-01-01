//! Whether a program that gives orders to a session was itself started by one.
//! Claude may run programs, and with them it could answer its own questions or
//! allow itself what it has to ask for. No wall: a program of the person's can
//! hide where it came from. It is for Claude to run into, not for an attacker.

/// The two ports of a connection: theirs and ours.
pub type Ports = (u16, u16);

/// The one of `sessions` (id and process of Claude Code) that started the
/// program at the other end, or what started us if there is no connection.
#[cfg(target_os = "linux")]
pub fn started_by(conn: Option<Ports>, sessions: &[(String, Option<u64>)]) -> Result<Option<usize>, String> {
    let who = match conn {
        Some(ports) => holders(ports),
        None => vec![std::os::unix::process::parent_id()],
    };
    if who.is_empty() {
        return Err("gossip can't tell which program this comes from, so it isn't passed on".into());
    }
    Ok(who.into_iter().find_map(|pid| above(pid).find_map(|pid| sessions.iter().position(|(id, claude)| *claude == Some(pid.into()) || says(pid, id)))))
}

// ponytail: only Linux tells us, and the switch says so; GetExtendedTcpTable on
// Windows and libproc on macOS would.
#[cfg(not(target_os = "linux"))]
pub fn started_by(_: Option<Ports>, _: &[(String, Option<u64>)]) -> Result<Option<usize>, String> {
    Ok(None)
}

/// The processes that have the other end of this connection open.
#[cfg(target_os = "linux")]
fn holders((theirs, ours): Ports) -> Vec<u32> {
    let port = |address: &str| u16::from_str_radix(address.rsplit(':').next()?, 16).ok();
    let socket = ["/proc/net/tcp", "/proc/net/tcp6"].iter().filter_map(|f| std::fs::read_to_string(f).ok()).find_map(|all| {
        let inode = |l: &str| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (port(f.get(1)?)? == theirs && port(f.get(2)?)? == ours).then(|| f.get(9).copied()).flatten().filter(|i| *i != "0").map(str::to_string)
        };
        all.lines().find_map(inode)
    });
    let Some(socket) = socket.map(|i| format!("socket:[{i}]")) else { return vec![] };
    let has = |pid: u32| std::fs::read_dir(format!("/proc/{pid}/fd")).into_iter().flatten().flatten().any(|f| std::fs::read_link(f.path()).is_ok_and(|to| to.as_os_str() == &socket[..]));
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|p| p.file_name().to_str()?.parse().ok()).filter(|pid| has(*pid)).collect()
}

/// A process, what started it, and so on.
#[cfg(target_os = "linux")]
fn above(pid: u32) -> impl Iterator<Item = u32> {
    let parent = |pid: &u32| {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The name before it may have anything in it.
        stat.rsplit(')').next()?.split_whitespace().nth(1)?.parse().ok().filter(|p| *p > 1)
    };
    std::iter::successors(Some(pid), parent).take(1000)
}

/// Whether it runs with what Claude Code tells its programs about session `id`.
#[cfg(target_os = "linux")]
fn says(pid: u32, id: &str) -> bool {
    let all = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
    all.split(|b| *b == 0).any(|v| v.strip_prefix(b"CLAUDE_CODE_SESSION_ID=") == Some(id.as_bytes()))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::process::{Command, Stdio};

    #[test]
    fn who_is_at_the_other_end() {
        let here = TcpListener::bind("127.0.0.1:0").unwrap();
        let theirs = TcpStream::connect(here.local_addr().unwrap()).unwrap();
        let ports = (theirs.local_addr().unwrap().port(), here.local_addr().unwrap().port());
        let me = std::process::id();
        assert_eq!(holders(ports), [me]);
        let known = |pid: u32| vec![("a".to_string(), None), ("b".to_string(), Some(u64::from(pid)))];
        assert_eq!(started_by(Some(ports), &known(me)), Ok(Some(1)));
        assert_eq!(started_by(Some(ports), &known(std::os::unix::process::parent_id())), Ok(Some(1)));
        assert_eq!(started_by(Some(ports), &known(0)), Ok(None));
        let (_held, _) = here.accept().unwrap();
        drop(theirs);
        assert!(started_by(Some(ports), &known(me)).is_err());
    }

    #[test]
    fn a_program_says_which_session_it_is_of() {
        let mut child = Command::new("sleep").arg("20").env("CLAUDE_CODE_SESSION_ID", "s-7").stdin(Stdio::null()).spawn().unwrap();
        assert!(above(child.id()).any(|p| p == std::process::id()));
        let said = (says(child.id(), "s-7"), says(child.id(), "s-77"));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(said, (true, false));
    }
}
