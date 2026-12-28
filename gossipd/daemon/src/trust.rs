//! Whom the person lets give work to an agent of theirs, and until when. An
//! agent goes by its own file (see `gossipd_core::trust`); only the person's
//! apps and the command line change one, and no message does.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gossipd_core::trust::{TrustFile, MAX_SECS};
use serde_json::{json, Value};

use crate::agents::{address, name_of, split, theirs};
use crate::state::{now_ts, Shared};

fn folder(shared: &Shared, agent: &str) -> std::path::PathBuf {
    shared.data_dir.join("agents").join(agent)
}

/// Who may give work now, and to which agent.
pub fn all(shared: &Shared) -> Vec<Value> {
    let store = shared.store.lock().unwrap();
    let mut rows = Vec::new();
    for a in store.agents() {
        let grants = TrustFile::new(&folder(shared, &a.name)).load();
        let mut live: Vec<_> = grants.into_iter().filter(|(_, g)| now_ts() < g.until).collect();
        live.sort_by(|a, b| a.0.cmp(&b.0));
        rows.extend(live.into_iter().map(|(id, g)| {
            json!({"agent": a.name, "name": name_of(shared, &store, &id), "id": id, "since": g.since, "until": g.until})
        }));
    }
    rows
}

/// What `params` ask for goes to an agent of ours. Its name is part of a path.
fn agent_in<'a>(shared: &Shared, params: &'a Value) -> Result<&'a str, String> {
    let agent = params["agent"].as_str().unwrap_or_default();
    let ours = shared.store.lock().unwrap().has_agent(agent);
    if ours { Ok(agent) } else { Err(format!("you have no agent {agent:?}")) }
}

pub fn set(shared: &Shared, params: &Value) -> Result<Value, String> {
    let agent = agent_in(shared, params)?;
    let secs = params["seconds"].as_f64().filter(|s| *s > 0.0 && *s <= MAX_SECS);
    let secs = secs.ok_or("seconds: more than 0, and 30 days at most")?;
    let id = params["id"].as_str().unwrap_or_default();
    let name = {
        let store = shared.store.lock().unwrap();
        let (account, other) = split(id);
        let known = if account == shared.my_id {
            other != agent && store.has_agent(other)
        } else {
            store.contact(account).is_some() && (other.is_empty() || theirs(&store, account).iter().any(|t| t.name == other))
        };
        if !known {
            return Err(format!("nobody by the id {id:?} could give {agent} work"));
        }
        name_of(shared, &store, id)
    };
    let folder = folder(shared, agent);
    std::fs::create_dir_all(&folder).map_err(|e| format!("cannot create {}: {e}", folder.display()))?;
    let g = TrustFile::new(&folder).grant(id, &name, secs, now_ts())?;
    changed(shared, agent);
    Ok(json!({"agent": agent, "id": id, "name": name, "since": g.since, "until": g.until}))
}

pub fn end(shared: &Shared, params: &Value) -> Result<Value, String> {
    let agent = agent_in(shared, params)?;
    let ended = revoke(shared, &folder(shared, agent), agent, |id| Some(id) == params["id"].as_str())?;
    Ok(json!({"ended": ended}))
}

/// `gone`, a contact or an agent of ours, gives nobody work any more, also not
/// once it is here again.
pub fn forget(shared: &Shared, gone: &str) -> Result<(), String> {
    let theirs = format!("{gone}/");
    revoke_all(shared, |agent, id| address(&shared.my_id, agent) == gone || id == gone || id.starts_with(&theirs))
}

/// Nor does anyone who isn't here: an older gossip left that to the agent,
/// which may not have run since.
pub fn forget_strangers(shared: &Shared) -> Result<(), String> {
    revoke_all(shared, |_, id| {
        let store = shared.store.lock().unwrap();
        let (account, agent) = split(id);
        let here = if account == shared.my_id { store.has_agent(agent) } else { store.contact(account).is_some() };
        !here
    })
}

fn revoke_all(shared: &Shared, which: impl Fn(&str, &str) -> bool) -> Result<(), String> {
    for agent in std::fs::read_dir(folder(shared, "")).into_iter().flatten().flatten() {
        let name = agent.file_name().to_string_lossy().into_owned();
        revoke(shared, &agent.path(), &name, |id| which(&name, id))?;
    }
    Ok(())
}

fn revoke(shared: &Shared, folder: &Path, agent: &str, which: impl Fn(&str) -> bool) -> Result<bool, String> {
    let file = TrustFile::new(folder);
    let mut any = false;
    for id in file.load().into_keys().filter(|id| which(id)) {
        any |= file.revoke(&id)?;
    }
    if any {
        changed(shared, agent);
    }
    Ok(any)
}

/// Tell the person's apps, and the agent itself.
fn changed(shared: &Shared, agent: &str) {
    shared.notifier.notify("trust/changed", json!({"to": address(&shared.my_id, agent)}));
}

/// Trust that is over, or was changed on the command line: tell the person's
/// apps, if there are any.
pub async fn watch(shared: Arc<Shared>) {
    let mut before = all(&shared);
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let agents = shared.agents.lock().unwrap().len();
        if crate::listen::attached() <= agents {
            continue;
        }
        let now = all(&shared);
        if now != before {
            before = now;
            shared.notifier.notify("trust/changed", json!({}));
        }
    }
}
