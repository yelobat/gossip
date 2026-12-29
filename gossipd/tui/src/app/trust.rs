//! Whom the person lets give work to an agent of theirs, and for how long.

use gossip_client::parse_duration;

use super::menu::{choice, menu};
use super::*;

pub struct Grant {
    /// Our agent's name.
    pub agent: String,
    /// Who may give it work.
    pub id: String,
    pub name: String,
    pub until: f64,
}

fn left(secs: f64) -> String {
    match (secs / 60.0).ceil() {
        m if m <= 90.0 => format!("{m} min"),
        m if m <= 47.0 * 60.0 => format!("{} h", (m / 60.0).round()),
        m => format!("{} days", (m / 1440.0).round()),
    }
}

impl App {
    fn grants(&self) -> impl Iterator<Item = &Grant> {
        self.trust.iter().flatten().filter(|g| self.clock < g.until)
    }

    fn until(&self, agent: &str, id: &str) -> Option<f64> {
        self.grants().find(|g| g.agent == agent && g.id == id).map(|g| g.until)
    }

    /// What an agent of ours is called here.
    pub fn agent_called<'a>(&'a self, agent: &'a str) -> &'a str {
        self.ours(agent).map_or(agent, |p| &p.name)
    }

    /// What whoever has the address `id`, or else `name`, is called, and who
    /// that is. Only whom the person means may give work: so the name they
    /// have themselves is there too, and the start of their address if others
    /// go by the same.
    pub fn exactly(&self, id: &str, name: &str) -> String {
        let full = |p: &Person| if p.name == p.real { p.name.clone() } else { format!("{} ({})", p.name, p.real) };
        let name = self.named(id).map_or_else(|| name.to_string(), full);
        match self.people.iter().flatten().any(|p| p.id != id && full(p) == name) {
            true => format!("{name}, {}", text::clip(id, 17)),
            false => name,
        }
    }

    pub fn agent_exactly(&self, agent: &str) -> String {
        self.exactly(&format!("{}/{agent}", self.me), agent)
    }

    fn says(&self, g: &Grant) -> String {
        format!("{} may give {} work for {}", self.exactly(&g.id, &g.name), self.agent_exactly(&g.agent), left(g.until - self.clock))
    }

    /// The trust between these two, in either direction. With one address:
    /// all that is about them.
    pub fn trusted(&self, one: &str, two: Option<&str>) -> Vec<String> {
        let about = |g: &&Grant| {
            let agent = format!("{}/{}", self.me, g.agent);
            let is = |id: &str| id == g.id || id == agent;
            is(one) && two.is_none_or(is)
        };
        self.grants().filter(about).map(|g| self.says(g)).collect()
    }

    /// When the time that is left has to be written anew.
    pub(super) fn time_runs(&self) -> impl Iterator<Item = f64> + '_ {
        self.grants().filter(|_| self.focused).map(|g| (g.until - self.clock) % 60.0)
    }

    pub(super) fn set_trust(&mut self, v: &Value) {
        let grant = |g: &Value| Grant { agent: s(g, "agent"), id: s(g, "id"), name: text::line(&s(g, "name")), until: g["until"].as_f64().unwrap_or(0.0) };
        let new: Vec<Grant> = v.as_array().into_iter().flatten().map(grant).collect();
        let Some(old) = self.trust.replace(new) else { return };
        // Say it in the conversation it is about.
        let same = |a: &Grant, b: &Grant| a.agent == b.agent && a.id == b.id;
        let given = self.trust.iter().flatten().filter(|g| !old.iter().any(|o| same(o, g) && o.until == g.until)).map(|g| (g, self.says(g)));
        let ended = old.iter().filter(|o| !self.trust.iter().flatten().any(|g| same(o, g)))
            .map(|o| (o, format!("{} can't give {} work any more", self.exactly(&o.id, &o.name), self.agent_exactly(&o.agent))));
        let lines: Vec<(String, Msg)> = given.chain(ended).map(|(g, body)| {
            let line = json!({"key": format!("trust:{}:{}:{}", g.agent, g.id, self.now), "kind": "note", "from": "", "to": "", "body": body, "ts": self.clock});
            (self.page_of(&g.id, &format!("{}/{}", self.me, g.agent)), self.msg(&line))
        }).collect();
        for (page, line) in lines {
            if let Some(t) = self.talks.get_mut(&page).filter(|t| t.loaded) {
                t.msgs.push(line);
            }
        }
    }

    /// `F5` on a conversation: about whom, if that isn't clear.
    pub(super) fn ask_trust(&mut self) {
        if self.cut_off() {
            return;
        }
        let row = |name: String, agent: &str, id: &str| choice(' ', name, "", Action::Trust(agent.into(), id.into()));
        let gives = |id: &str, agent: &str| row(format!("{} gives {} work", self.exactly(id, id), self.agent_exactly(agent)), agent, id);
        if let Some(c) = self.overheard() {
            let (ours, with) = (c.ours.clone(), c.with.clone());
            if c.gone || self.named(&with).is_none() {
                let gone = format!("{} is no longer among your contacts", self.called(&with, &c.with_name));
                return self.say(gone);
            }
            let Some(other) = with.strip_prefix(&format!("{}/", self.me)) else {
                return self.act(Action::Trust(ours, with));
            };
            let list = vec![gives(&format!("{}/{ours}", self.me), other), gives(&with, &ours)];
            return self.show(menu("Who gives whom work?", list));
        }
        if let Some(id) = self.person().map(|p| p.id.clone()) {
            self.trust_with(&id);
        }
    }

    /// Who may give work to `id`, if that is an agent of ours, or else to
    /// which agent `id` may.
    pub(super) fn trust_with(&mut self, id: &str) {
        let row = |name: String, agent: &str, id: &str| choice(' ', name, "", Action::Trust(agent.into(), id.into()));
        let Some(p) = self.named(id) else { return };
        let (title, none, list): (_, _, Vec<Choice>) = if let (true, Some((_, agent))) = (p.own, p.id.split_once('/')) {
            (
                format!("Who may give {} work", p.name),
                format!("Nobody but you may give {} work. Press t on the line of somebody to let them", p.name),
                self.grants().filter(|g| g.agent == agent).map(|g| row(self.says(g), agent, &g.id)).collect(),
            )
        } else {
            let ours = self.people.iter().flatten().filter(|a| a.own);
            (
                format!("Which agent may {} give work to?", self.exactly(&p.id, &p.name)),
                "You have no agents here yet".into(),
                ours.filter_map(|a| Some(row(self.exactly(&a.id, &a.name), a.id.split_once('/')?.1, &p.id))).collect(),
            )
        };
        match list.is_empty() {
            true => self.say(none),
            false => self.show(menu(title, list)),
        }
    }

    pub(super) fn show_trust(&mut self, agent: String, id: String) {
        let until = self.until(&agent, &id);
        self.show(Over::Trust { agent, id, until, pick: 0 });
    }

    /// The title, what it means, and what can be done. What was opened when
    /// trust was other than now only leads back.
    pub fn trust_panel(&self, agent: &str, id: &str, until: Option<f64>) -> (String, String, Vec<Choice>) {
        let (who, ours) = (self.exactly(id, id), self.agent_exactly(agent));
        let now = self.until(agent, id);
        let title = match now {
            Some(end) => format!("{who} may give {ours} work for {}", left(end - self.clock)),
            None if until.is_some() => format!("{who} can't give {ours} work any more"),
            None => format!("May {who} give {ours} work?"),
        };
        if now != until {
            return (title, "This changed just now.".into(), vec![choice('g', "Go on", "", Action::Trust(agent.into(), id.into()))]);
        }
        let set = |key: char, name: &str, secs: f64| {
            let said = format!("{who} may give {ours} work for {}", left(secs));
            choice(key, name, "", Action::Call("trust/set", json!({"agent": agent, "id": id, "seconds": secs}), said))
        };
        let from = if now.is_some() { " from now" } else { "" };
        let mut list = vec![
            set('1', &format!("For 1 hour{from}"), 3600.0),
            set('2', &format!("For 2 hours{from}"), 7200.0),
            set('d', &format!("For 1 day{from}"), 86400.0),
            choice('o', "For another time", "", Action::Prompt(What::Trust { agent: agent.into(), id: id.into(), until })),
        ];
        if now.is_some() {
            let said = format!("{who} can't give {ours} work any more");
            list.push(choice('e', "End it now", "", Action::Call("trust/end", json!({"agent": agent, "id": id}), said)));
        }
        let means = format!("{ours} will do what {who} asks, as if you had asked. This is for what they ask from now on: anything they asked before has to be sent again.");
        (title, means, list)
    }

    pub(super) fn trust_for(&mut self, agent: &str, id: &str, until: Option<f64>, typed: &str) -> Result<(), String> {
        let secs = parse_duration(typed)?;
        if self.until(agent, id) != until {
            self.show_trust(agent.into(), id.into());
            self.say("This changed just now");
            return Ok(());
        }
        let said = format!("{} may give {} work for {}", self.exactly(id, id), self.agent_exactly(agent), left(secs));
        self.ask(Tag::Done(said), "trust/set", json!({"agent": agent, "id": id, "seconds": secs}));
        Ok(())
    }
}
