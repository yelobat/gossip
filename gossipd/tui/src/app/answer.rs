//! What Claude asks in a session, answered here: its questions, and what it
//! may not do without asking. One sees all of it first, and whatever one
//! answers is the answer to that.

use super::menu::choice;
use super::sessions::named;
use super::*;
use crate::page::On;

#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    /// "Bash: Run the tests".
    pub line: String,
    pub input: String,
    /// What it is answered by; without one, only its terminal can.
    pub id: Option<u64>,
    pub kind: String,
    pub questions: Vec<Question>,
    /// What it could do from then on without asking, and where that is kept if
    /// it can be for good.
    pub always: Vec<String>,
    pub saved: String,
    /// How many others wait behind it.
    pub more: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub text: String,
    /// Each with what it means.
    pub options: Vec<(String, String)>,
    pub many: bool,
}

/// What one is about to answer, as it was when one went to it.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub session: String,
    pub name: String,
    pub ask: Ask,
    /// Looking at what it could do from then on.
    pub always: bool,
    /// The answers to the questions before this one, and those marked for it.
    pub said: Vec<String>,
    pub on: Vec<bool>,
    pub pick: usize,
    /// So many lines further down.
    pub down: usize,
}

/// What can be chosen there.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Allow(Option<&'static str>),
    Always,
    Refuse,
    Instead,
    Option(usize),
    Own,
    SwitchOn,
}

impl Ask {
    pub fn read(v: &Value) -> Self {
        let words = |v: &Value| text::line(v.as_str().unwrap_or(""));
        let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
        Ask {
            line: named(&text::line(&s(v, "tool")), &s(v, "text")),
            input: s(v, "input"),
            id: v["id"].as_u64(),
            kind: s(v, "kind"),
            questions: list(&v["questions"]).iter().map(|q| Question {
                text: s(q, "question"),
                options: list(&q["options"]).iter().map(|o| (words(&o[0]), words(&o[1]))).collect(),
                many: q["many"] == true,
            }).collect(),
            always: list(&v["always"]).iter().map(words).collect(),
            saved: words(&v["saved"]),
            more: v["more"].as_u64().unwrap_or(0),
        }
    }
}

impl Answer {
    /// The question one is at.
    pub fn question(&self) -> Option<&Question> {
        self.ask.questions.get(self.said.len())
    }
}

/// What switching it on means.
pub fn about_approving() -> &'static str {
    if cfg!(target_os = "linux") {
        "Claude then does what you allow here, as if you had said yes in its terminal. Any program that runs under your name on this computer can use gossip as well. What a Claude session starts is refused, but a program that means harm can get around that."
    } else {
        "Claude then does what you allow here, as if you had said yes in its terminal. Any program that runs under your name on this computer can use gossip as well, also one that a Claude session starts: on this system gossip can't tell them apart."
    }
}

impl App {
    /// What the session `id` asks, if it can be answered here.
    fn asking(&self, id: &str) -> Option<Answer> {
        let s = self.session(id)?;
        let ask = s.ask.clone().filter(|a| a.id.is_some())?;
        let on = vec![false; ask.questions.first().map_or(0, |q| q.options.len())];
        Some(Answer { session: s.id.clone(), name: s.name.clone(), ask, always: false, said: Vec::new(), on, pick: 0, down: 0 })
    }

    /// Those of `ids` that ask something.
    pub(super) fn that_ask(&self, on: &[On]) -> Vec<String> {
        on.iter().filter_map(|on| if let On::Session(id) = on { Some(id.clone()) } else { None }).filter(|id| self.session(id).is_some_and(|s| s.ask.is_some())).collect()
    }

    pub(super) fn answer_session(&mut self, ids: &[String]) {
        match ids.iter().find_map(|id| self.asking(id)) {
            Some(a) => self.show(Over::Answer(a)),
            None => self.say("Answer it in the terminal it runs in"),
        }
    }

    pub(super) fn refuse_sessions(&mut self, ids: &[String]) {
        let all: Vec<Answer> = ids.iter().filter_map(|id| self.asking(id)).collect();
        if all.is_empty() {
            return self.say("Answer it in the terminal it runs in");
        }
        if !self.cut_off() {
            all.iter().for_each(|a| self.pass_on(a, json!({"allow": false}), format!("Refused. {} waits for you", a.name)));
        }
    }

    fn pass_on(&mut self, a: &Answer, mut said: Value, done: String) {
        (said["id"], said["ask"]) = (json!(a.session), json!(a.ask.id));
        self.ask(Tag::Done(done), "session/answer", said);
    }

    /// What can be answered.
    pub fn replies(&self, a: &Answer) -> Vec<Choice> {
        let can = |key, name: &str, note: &str, reply| choice(key, name, note, Action::Reply(reply));
        if let Some(q) = a.question() {
            let mark = |i: usize| if !q.many { "" } else if a.on[i] { "[x] " } else { "[ ] " };
            let options = q.options.iter().enumerate().zip('1'..='9');
            let mut list: Vec<Choice> = options.map(|((i, o), key)| can(key, &format!("{}{}", mark(i), o.0), "", Reply::Option(i))).collect();
            list.push(can('o', "Something else, in your own words", "", Reply::Own));
            list.push(can('n', "Don't answer", "it stops and waits for you", Reply::Refuse));
            return list;
        }
        if a.always {
            let mut list = vec![can('y', "Allow it in this session", "", Reply::Allow(Some("session")))];
            if !a.ask.saved.is_empty() {
                list.push(can('g', "Allow it for good", &a.ask.saved, Reply::Allow(Some("saved"))));
            }
            return list;
        }
        let plan = a.ask.kind == "plan";
        let yes = if plan { "Approve it" } else { "Allow it, this once" };
        let mut list = vec![match self.approving {
            true => can('y', yes, if plan { "it starts to work" } else { "" }, Reply::Allow(None)),
            false => can('y', yes, "first this has to be switched on", Reply::SwitchOn),
        }];
        if self.approving && !a.ask.always.is_empty() {
            list.push(can('a', "Always allow such things", "shows what exactly", Reply::Always));
        }
        list.push(can('n', "Refuse it", "it stops and waits for you", Reply::Refuse));
        list.push(can('w', "Refuse it, and say what to do instead", "", Reply::Instead));
        list
    }

    pub(super) fn reply_with(&mut self, mut a: Answer, reply: Reply) {
        match reply {
            Reply::SwitchOn => return self.show(Over::Switch { then: Some(Box::new(a)), pick: 0 }),
            Reply::Own => return self.prompt(What::Own(Box::new(a))),
            Reply::Instead => return self.prompt(What::Instead(Box::new(a))),
            Reply::Always => {
                (a.always, a.pick, a.down) = (true, 0, 0);
                return self.show(Over::Answer(a));
            }
            Reply::Option(i) if a.question().is_some_and(|q| q.many) => {
                (a.on[i], a.pick) = (!a.on[i], i);
                return self.show(Over::Answer(a));
            }
            _ => {}
        }
        if self.cut_off() {
            return self.show(Over::Answer(a));
        }
        match reply {
            Reply::Option(i) => {
                let label = a.question().map_or(String::new(), |q| q.options[i].0.clone());
                self.answer_with(a, label);
            }
            Reply::Allow(always) => {
                let mut said = json!({"allow": true});
                if let Some(how) = always {
                    said["always"] = json!(how);
                }
                self.pass_on(&a, said, format!("Allowed. {} goes on", a.name));
            }
            _ => self.pass_on(&a, json!({"allow": false}), format!("Refused. {} waits for you", a.name)),
        }
    }

    /// The options that are marked, and `own` words if there are any.
    fn marked_and(a: &Answer, own: &str) -> String {
        let marked = a.question().into_iter().flat_map(|q| q.options.iter().zip(&a.on)).filter(|(_, on)| **on).map(|(o, _)| &o.0[..]);
        marked.chain((!own.is_empty()).then_some(own)).collect::<Vec<_>>().join(", ")
    }

    /// Done with the question one is at: on to the next, or that was all.
    pub(super) fn answer_with(&mut self, mut a: Answer, answer: String) {
        a.said.push(answer);
        match a.question().map(|q| q.options.len()) {
            Some(n) => {
                (a.on, a.pick, a.down) = (vec![false; n], 0, 0);
                self.show(Over::Answer(a));
            }
            None => self.pass_on(&a, json!({"allow": true, "answers": a.said}), format!("Answered. {} goes on", a.name)),
        }
    }

    pub(super) fn own_words(&mut self, a: Answer, typed: &str) {
        let all = Self::marked_and(&a, typed);
        self.answer_with(a, all);
    }

    /// Refuse it, with what to do instead. Should that be over by now, one has
    /// the words back.
    pub(super) fn instead(&mut self, a: &Answer, text: String) {
        let params = json!({"id": a.session, "ask": a.ask.id, "allow": false, "text": text});
        self.ask(Tag::Sent { to: format!("{VIEW}{}", a.session), name: a.name.clone(), text }, "session/answer", params);
    }

    pub(super) fn key_answer(&mut self, k: KeyEvent, mut a: Answer) {
        let mut list = self.replies(&a);
        a.pick = a.pick.min(list.len() - 1);
        let chosen = |list: &mut Vec<Choice>, i| if let Action::Reply(r) = list.swap_remove(i).action { r } else { Reply::Refuse };
        let many = a.question().is_some_and(|q| q.many);
        let page = (self.size.1 / 3).max(1) as usize;
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return,
            KeyCode::Char(' ') if many => {
                if let Reply::Option(i) = chosen(&mut list, a.pick) {
                    return self.reply_with(a, Reply::Option(i));
                }
            }
            KeyCode::Char(c) => {
                if let Some(i) = list.iter().position(|o| o.key == c) {
                    return self.reply_with(a, chosen(&mut list, i));
                }
            }
            KeyCode::Enter => match chosen(&mut list, a.pick) {
                Reply::Option(_) if many => match Self::marked_and(&a, "") {
                    none if none.is_empty() => self.say("Mark at least one first, with its number or Space"),
                    all if !self.cut_off() => return self.answer_with(a, all),
                    _ => {}
                },
                reply => return self.reply_with(a, reply),
            },
            KeyCode::Up | KeyCode::BackTab => a.pick = (a.pick + list.len() - 1) % list.len(),
            KeyCode::Down | KeyCode::Tab => a.pick = (a.pick + 1) % list.len(),
            KeyCode::PageDown => a.down = (a.down + page).min(ui::answer_overflow(self, &a)),
            KeyCode::PageUp => a.down = a.down.min(ui::answer_overflow(self, &a)).saturating_sub(page),
            _ => {}
        }
        self.over = Some(Over::Answer(a));
    }

    pub fn switches(&self) -> Vec<Choice> {
        vec![choice('y', "Switch it on", "", Action::Approving(true)), choice('n', "Leave it off", "", Action::Status)]
    }

    pub(super) fn key_switch(&mut self, k: KeyEvent, then: Option<Box<Answer>>, mut pick: usize) {
        let n = self.switches().len();
        let yes = match k.code {
            KeyCode::Char('y') => true,
            KeyCode::Enter => pick == 0,
            KeyCode::Esc | KeyCode::Char('q' | 'n') => return,
            _ => {
                if matches!(k.code, KeyCode::Up | KeyCode::BackTab | KeyCode::Down | KeyCode::Tab) {
                    pick = (pick + 1) % n;
                }
                return self.show(Over::Switch { then, pick });
            }
        };
        if yes && !self.cut_off() {
            self.approve(true);
            self.over = then.map(|a| Over::Answer(*a));
        }
    }

    pub(super) fn approve(&mut self, on: bool) {
        let said = if on { "You can allow here what Claude asks to do" } else { "What Claude asks to do is allowed in its terminal only" };
        self.ask(Tag::Done(said.into()), "session/approving", json!({"on": on}));
    }

    /// What one is answering has been answered elsewhere, or is over: the next
    /// key must not go to another request.
    pub(super) fn still_asked(&mut self) {
        let (a, words) = match &self.over {
            Some(Over::Answer(a)) => (a, None),
            Some(Over::Switch { then: Some(a), .. }) => (&**a, None),
            Some(Over::Ask { what: What::Own(a) | What::Instead(a), edit, .. }) => (&**a, Some(edit.text.clone())),
            _ => return,
        };
        if self.session(&a.session).and_then(|s| s.ask.as_ref()).is_some_and(|ask| ask.id == a.ask.id) {
            return;
        }
        let (id, name) = (format!("{VIEW}{}", a.session), a.name.clone());
        self.over = None;
        match words.filter(|w| !w.trim().is_empty()) {
            Some(words) => {
                self.returned(id, &name, &words);
                self.warn(format!("{name} no longer asks that. What you wrote is kept there"));
            }
            None => self.say(format!("{name} no longer asks that")),
        }
    }
}
