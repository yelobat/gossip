//! What goes on in a Claude Code session, as rows that people can read. The
//! hooks module of our plugin passes on what Claude Code tells it, unchanged:
//! whatever may have to change with Claude Code is here.

use std::collections::VecDeque;

use serde_json::{json, Value};

use crate::requests::request;

/// The last rows that are kept for a gossipd that starts later.
pub const MOST_ROWS: usize = 400;
/// The longest text of a row, and of what went into a tool or came out of it.
const MOST_TEXT: usize = 50_000;
const MOST_TOOL: usize = 4_000;
const MOST_LINE: usize = 200;
/// The tool with which Claude asks the person something.
pub const QUESTION: &str = "AskUserQuestion";
pub const PLAN: &str = "ExitPlanMode";
/// Claude Code takes no prompt that begins with a slash, such as a path, from
/// a plugin. This is nothing that anybody sees.
const NO_COMMAND: char = '\u{200b}';
/// Plugins bring as many as they like.
const MOST_COMMANDS: usize = 1000;
const SHORTER: &str = "the conversation was made shorter";

/// A session as far as we have seen it.
#[derive(Default)]
pub struct Session {
    pub about: serde_json::Map<String, Value>,
    /// What it wants to do, by the number that the plugin gave it: it says when
    /// each is over. Those with an `id` can be answered here. The person is asked
    /// only if nothing else, such as a hook of theirs, answers: Claude Code then
    /// says that it waits.
    wants: Vec<(Option<u64>, Value)>,
    /// What Claude Code says that it waits for.
    waits: String,
    /// The plugin counts from 1 each time it is loaded. Outside, no number comes
    /// twice: what was answered must not be taken for an answer to another.
    pub first: u64,
    rows: VecDeque<Value>,
    /// The reply as far as it is written.
    writing: String,
    /// How many keys were made up.
    made: u64,
    /// What the person wrote in gossip and has not gone in yet, by its number.
    waiting: Vec<(u64, String)>,
    sent: u64,
}

/// `s` without what a terminal might obey, and at most `max` bytes of it.
fn clean(s: &str, max: usize) -> String {
    let (mut out, mut chars) = (String::new(), s.chars().peekable());
    while let Some(c) = chars.next() {
        // Colours and the like: numbers, and a letter.
        if c == '\u{9b}' || c == '\u{1b}' && chars.next_if_eq(&'[').is_some() {
            while chars.next_if(|c| (' '..='?').contains(c)).is_some() {}
            chars.next_if(|c| ('@'..='~').contains(c));
        } else if !c.is_control() || matches!(c, '\n' | '\t') {
            out.push(c);
        }
    }
    if out.len() > max {
        let end = (0..=max).rev().find(|i| out.is_char_boundary(*i)).unwrap_or(0);
        out.truncate(end);
        out.push('\u{2026}');
    }
    out
}

fn line(s: &str) -> String {
    let first = s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    clean(first, MOST_LINE)
}

/// The words in `content`: a string, or blocks of which some have text.
fn words(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => {
            let text = |b: &Value| match b["type"].as_str() {
                Some("text") => b["text"].as_str().map(str::to_string),
                Some("image") => Some("(a picture)".into()),
                _ => None,
            };
            blocks.iter().filter_map(text).collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

/// Claude's questions, with the answers it offers. What a single one asks is
/// said above it.
fn questions(all: &[Value]) -> String {
    let get = |v: &Value, key: &str| v[key].as_str().unwrap_or("").to_string();
    let offer = |(i, o): (usize, &Value)| format!("{}. {}: {}", i + 1, get(o, "label"), get(o, "description")).trim_end_matches([':', ' ']).to_string();
    let one = |q: &Value| {
        let asked = Some(get(q, "question")).filter(|_| all.len() > 1);
        asked.into_iter().chain(q["options"].as_array().into_iter().flatten().enumerate().map(offer)).collect::<Vec<_>>().join("\n")
    };
    all.iter().map(one).collect::<Vec<_>>().join("\n")
}

/// Whether Claude Code wrote this in the person's name, for the model only.
/// It is a tag with a hyphen and ends with one, unlike most that somebody
/// asks about a web page.
fn from_the_program(text: &str) -> bool {
    let tag = text.trim_start().strip_prefix('<').and_then(|t| t.split(['>', ' ', '\n']).next());
    tag.is_some_and(|t| t.contains('-') && !t.starts_with('!') && text.trim_end().ends_with('>'))
        || ["[Image: original ", "Base directory for this skill:", "Another Claude session sent a message:"].iter().any(|s| text.starts_with(s))
}

/// What is between `<tag>` and its end in `text`.
fn tagged<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(&format!("<{tag}>"))?;
    Some(rest.split_once(&format!("</{tag}>"))?.0)
}

/// What somebody typed, without the marks around what they pasted.
fn typed(text: &str) -> String {
    let mark = |l: &&str| l.starts_with("<pasted_content id=") || l.starts_with("</pasted_content id=");
    let lines: Vec<&str> = text.trim_start_matches(NO_COMMAND).lines().filter(|l| !mark(l)).collect();
    clean(lines.join("\n").trim_start_matches('\n').trim_end(), MOST_TEXT)
}

/// Who says what in a message under the person's name; "shell": what came out
/// of the command they ran. The rest is between the program and the model.
fn unwrapped(text: &str) -> Option<(&'static str, String)> {
    let text = text.trim_end();
    let is = |start: &str| text.trim_start().starts_with(start);
    Some(match () {
        _ if is("[Request interrupted by user") => ("note", "stopped".into()),
        _ if is("This session is being continued from a previous") => ("note", SHORTER.into()),
        _ if is("<task-notification>") => ("note", line(tagged(text, "summary")?)),
        _ if is("<bash-input>") => ("you", format!("! {}", typed(tagged(text, "bash-input")?.trim_start()))),
        _ if is("<bash-stdout>") => {
            let out = [tagged(text, "bash-stdout"), tagged(text, "bash-stderr")].into_iter().flatten().map(str::trim_end);
            ("shell", clean(&out.filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n"), MOST_TOOL))
        }
        _ if is("<local-command-stdout>") => ("shell", clean(tagged(text, "local-command-stdout")?.trim(), MOST_TOOL)),
        _ if is("<command-name>") || is("<command-message>") => {
            let args = typed(tagged(text, "command-args").unwrap_or("").trim_start());
            ("you", format!("{} {args}", typed(tagged(text, "command-name")?)).trim_end().into())
        }
        _ if text.is_empty() || from_the_program(text) => return None,
        _ => ("you", typed(text)),
    })
}

/// The row of a command that the person ran, with what came out of it.
fn with_output(row: &Value, out: &str) -> Option<Value> {
    let ran = row["text"].as_str().filter(|t| row["who"] == "you" && (t.starts_with("! ") || t.starts_with('/')) && !out.is_empty())?;
    let mut row = row.clone();
    row["text"] = json!(format!("{ran}\n{out}"));
    Some(row)
}

/// Why Claude Code didn't do what was asked of it, as the person may read it.
fn reason(why: &str) -> String {
    let said = why.split_once("$.").and_then(|(_, r)| r.split_once(": ")).map_or(why, |(_, r)| r);
    match () {
        _ if said.contains("stopped and nobody has sent input") => "it was stopped with Esc in its terminal. Write something there first".into(),
        _ if said.starts_with("no turn is running") => "Claude has not begun yet, or does what only its terminal can stop".into(),
        _ if said.ends_with("is already ending") => "it was just ending".into(),
        _ => line(&clean(said, usize::MAX).split_whitespace().collect::<Vec<_>>().join(" ")),
    }
}

/// What a tool is called here.
pub fn called(tool: &str) -> String {
    match tool {
        QUESTION => "Question".into(),
        PLAN => "Plan".into(),
        _ => line(tool),
    }
}

/// What a tool was asked to do, in a line and whole.
pub fn asked(tool: &str, input: &Value) -> (String, String) {
    let get = |key: &str| input[key].as_str().filter(|s| !s.trim().is_empty());
    if let Some(plan) = get("plan").filter(|_| tool == PLAN) {
        let first = plan.lines().map(|l| l.trim_start_matches('#').trim()).find(|l| !l.is_empty());
        return (line(first.unwrap_or("")), clean(plan, MOST_TOOL));
    }
    let whole = match (get("command"), input["questions"].as_array().filter(|_| tool == QUESTION)) {
        (Some(command), _) => command.to_string(),
        (_, Some(all)) => questions(all),
        _ => input.as_object().filter(|o| !o.is_empty()).map_or(String::new(), |o| {
            let value = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
            o.iter().map(|(k, v)| format!("{k}: {}", value(v))).collect::<Vec<_>>().join("\n")
        }),
    };
    let question = input["questions"][0]["question"].as_str().filter(|_| tool == QUESTION);
    let names = ["description", "command", "file_path", "path", "pattern", "query", "url", "skill", "prompt"];
    let short = question.or_else(|| names.iter().find_map(|k| get(k)));
    (short.map_or_else(|| line(&whole), line), clean(&whole, MOST_TOOL))
}

impl Session {
    /// Everything there is to say of it, for a gossipd that knows nothing yet.
    pub fn whole(&self) -> Value {
        let mut all = self.about.clone();
        all.insert("fresh".into(), json!(true));
        all.insert("rows".into(), json!(self.rows));
        if !self.writing.is_empty() {
            all.insert("write".into(), json!(self.writing));
        }
        if !self.waiting.is_empty() {
            all.insert("waiting".into(), self.waits());
        }
        Value::Object(all)
    }

    fn waits(&self) -> Value {
        self.waiting.iter().map(|(_, text)| clean(text, MOST_TEXT)).collect()
    }

    /// The person wrote `text` in gossip: what the plugin has to do, and what
    /// is new by it. It tells what came of it by the number.
    pub fn order(&mut self, text: &str) -> (Option<Value>, Value) {
        let text = clean(text, usize::MAX).trim_start_matches('\n').trim_end().to_string();
        if text.is_empty() {
            return (None, Value::Null);
        }
        self.sent += 1;
        let command = text.strip_prefix('/').map(|t| t.split_once(char::is_whitespace).unwrap_or((t, "")));
        let order = match command.filter(|(name, _)| !name.is_empty() && !name.contains('/')) {
            Some((name, args)) => json!({"do": "run", "n": self.sent, "command": name, "args": args.trim()}),
            _ if text.trim_start().starts_with('/') => json!({"do": "say", "n": self.sent, "text": format!("{NO_COMMAND}{text}")}),
            _ => json!({"do": "say", "n": self.sent, "text": text}),
        };
        self.waiting.push((self.sent, text));
        (Some(order), json!({"waiting": self.waits()}))
    }

    /// Take in an event of the plugin. What is new by it, if anything, for
    /// `session/update`.
    pub fn take(&mut self, event: &Value, now: f64) -> Option<Value> {
        let text = || event["text"].as_str().unwrap_or("");
        match event["is"].as_str()? {
            "session" => {
                let name = json!({"name": line(event["name"].as_str()?)});
                self.about.insert("name".into(), name["name"].clone());
                Some(name)
            }
            "past" => {
                // After /clear it goes on as another conversation.
                if event["fresh"] == true {
                    self.rows.clear();
                    self.writing.clear();
                }
                let mut past: Vec<Value> = Vec::new();
                for row in event["rows"].as_array().into_iter().flatten().flat_map(|m| self.past(m)) {
                    if row["who"] != "shell" {
                        past.push(row);
                    } else if let Some(all) = past.last().and_then(|last| with_output(last, row["text"].as_str()?)) {
                        *past.last_mut().expect("it was there") = all;
                    }
                }
                // What has come since stays after it.
                let since = std::mem::take(&mut self.rows);
                self.keep(past);
                self.keep(since.into());
                Some(self.whole())
            }
            "prompt" => {
                let who = match event["from"].as_str() {
                    Some("composer" | "bridge" | "sdk") => "you",
                    _ => "note",
                };
                let said = match who {
                    "you" => typed(text()),
                    _ => unwrapped(text()).map_or_else(|| line(text().lines().find(|l| !l.trim().is_empty() && !l.starts_with('<')).unwrap_or("")), |(_, s)| line(&s)),
                };
                if said.trim().is_empty() {
                    return None;
                }
                let key = self.key();
                self.rows(vec![json!({"key": key, "who": who, "text": said, "ts": now})], false)
            }
            "row" => {
                let uuid = event["uuid"].as_str().unwrap_or("");
                let (rows, written) = match event["door"].as_str()? {
                    "response" => (self.response(uuid, &event["content"], now), true),
                    "tool-result" => {
                        self.wants.retain(|(n, _)| n.is_some());
                        (self.results(&event["content"]), false)
                    }
                    // It says so in several rows.
                    "compaction" if self.rows.back().is_some_and(|r| r["text"] == SHORTER) => return None,
                    "compaction" => (vec![json!({"key": uuid, "who": "note", "text": SHORTER, "ts": now})], false),
                    door @ ("note" | "command") => {
                        let row = match unwrapped(&words(&event["content"]))? {
                            ("shell", out) => with_output(self.rows.back()?, &out)?,
                            (who, text) if who == "note" || door == "command" && text.starts_with("! ") => json!({"key": uuid, "who": who, "text": text, "ts": now}),
                            // We have heard of it as it was typed.
                            _ => return None,
                        };
                        (vec![row], false)
                    }
                    _ => return None,
                };
                self.rows(rows, written)
            }
            "text" => {
                let more = clean(text(), MOST_TEXT);
                if more.is_empty() || self.writing.len() > MOST_TEXT {
                    return None;
                }
                self.writing += &more;
                Some(json!({"write": more}))
            }
            "state" => {
                if event["status"] != "waiting" {
                    self.wants.retain(|(n, _)| n.is_some());
                }
                let state = match event["status"].as_str()? {
                    "busy" => "working",
                    "waiting" => "asks",
                    _ => "idle",
                };
                let mut new = json!({"state": state});
                if state == "asks" {
                    self.waits = event["waitingFor"].as_str().map_or("something".into(), line);
                    new["ask"] = self.asks();
                }
                if state == "working" && self.about.get("state").is_none_or(|s| s == "idle") && !self.writing.is_empty() {
                    // Nothing came of what was written before.
                    self.writing.clear();
                    new["written"] = json!(true);
                }
                self.about.insert("state".into(), new["state"].clone());
                self.about.insert("ask".into(), new["ask"].clone());
                Some(new)
            }
            "ask" => {
                let n = event["n"].as_u64().and_then(|n| n.checked_add(self.first));
                // Of one without a number nobody says when it is over.
                self.wants.retain(|(old, _)| old.is_some());
                self.wants.push((n, request(event, n)));
                self.now_asks()
            }
            "asked" => {
                let at = self.wants.iter().position(|(n, _)| n.is_some_and(|n| event["n"] == n - self.first))?;
                match event["here"] == true {
                    // It may still be open in the terminal.
                    true => drop(self.wants[at].1.as_object_mut()?.remove("id")),
                    false => drop(self.wants.remove(at)),
                }
                self.now_asks()
            }
            "takes" => {
                self.about.insert("takes".into(), json!(true));
                Some(json!({"takes": true}))
            }
            "commands" => {
                let all = event["all"].as_array()?.iter().map(|c| (line(c[0].as_str().unwrap_or("")), line(c[1].as_str().unwrap_or(""))));
                let all: Vec<_> = all.filter(|(name, _)| !name.is_empty() && !name.contains([' ', '/'])).take(MOST_COMMANDS).collect();
                self.about.insert("commands".into(), json!(all));
                Some(json!({"commands": all}))
            }
            went @ ("in" | "out") => {
                let at = self.waiting.iter().position(|(n, _)| event["n"] == *n)?;
                let text = self.waiting.remove(at).1;
                // What didn't go in may be nowhere else.
                let text = if went == "in" { clean(&text, MOST_TEXT) } else { text };
                let mut rows = vec![json!({"key": self.key(), "who": "you", "text": text, "ts": now})];
                if went == "out" {
                    let why = event["why"].as_str().map_or(String::new(), |why| format!(": {}", reason(why)));
                    rows.push(json!({"key": self.key(), "who": "note", "text": format!("not sent{why}"), "ts": now}));
                }
                let mut new = self.rows(rows, false)?;
                new["waiting"] = self.waits();
                Some(new)
            }
            "stopped" => {
                let text = event["why"].as_str().map_or("stopped".into(), |why| format!("not stopped: {}", reason(why)));
                let key = self.key();
                self.rows(vec![json!({"key": key, "who": "note", "text": text, "ts": now})], false)
            }
            _ => None,
        }
    }

    /// The person allowed something, or not, or answered a question.
    pub fn answer(&mut self, said: &Value) -> Option<Value> {
        let id = said["ask"].as_u64()?;
        // Once: nobody is shown that it can be answered from now on.
        let (_, ask) = self.wants.iter_mut().find(|(n, ask)| *n == Some(id) && !ask["id"].is_null())?;
        ask.as_object_mut()?.remove("id");
        let n = id.checked_sub(self.first)?;
        let mut order = json!({"do": "answer", "n": n, "allow": said["allow"] == true});
        for key in ["always", "answers"] {
            if !said[key].is_null() {
                order[key] = said[key].clone();
            }
        }
        Some(order)
    }

    /// What the person is asked: first what they can answer here. And how many
    /// more there are.
    fn asks(&self) -> Value {
        let first = self.wants.iter().find(|(_, ask)| !ask["id"].is_null()).or(self.wants.first());
        let mut ask = first.map_or_else(|| json!({"text": self.waits}), |(_, ask)| ask.clone());
        if self.wants.len() > 1 {
            ask["more"] = json!(self.wants.len() - 1);
        }
        ask
    }

    /// That, if Claude Code has said that it waits.
    pub fn now_asks(&mut self) -> Option<Value> {
        let ask = self.about.get("state").filter(|s| *s == "asks").map(|_| self.asks())?;
        self.about.insert("ask".into(), ask.clone());
        Some(json!({"state": "asks", "ask": ask}))
    }

    fn key(&mut self) -> String {
        self.made += 1;
        format!("g{}", self.made)
    }

    /// The same as gossipd does it.
    fn keep(&mut self, rows: Vec<Value>) {
        for row in rows {
            // A tool's row comes again with what came out of it.
            match self.rows.iter_mut().rev().find(|r| r["key"] == row["key"]) {
                Some(old) => *old = row,
                None => self.rows.push_back(row),
            }
            if self.rows.len() > MOST_ROWS {
                self.rows.pop_front();
            }
        }
    }

    fn rows(&mut self, rows: Vec<Value>, written: bool) -> Option<Value> {
        if rows.is_empty() {
            return None;
        }
        let mut new = json!({"rows": rows});
        if written {
            self.writing.clear();
            new["written"] = json!(true);
        }
        self.keep(rows);
        Some(new)
    }

    /// Rows of something Claude wrote or did.
    fn response(&mut self, uuid: &str, content: &Value, now: f64) -> Vec<Value> {
        let row = |(i, b): (usize, &Value)| match b["type"].as_str()? {
            "text" => {
                let text = clean(b["text"].as_str()?, MOST_TEXT);
                (!text.trim().is_empty()).then(|| json!({"key": format!("{uuid}:{i}"), "who": "claude", "text": text.trim_end(), "ts": now}))
            }
            "tool_use" => Some(tool(b["id"].as_str()?, b["name"].as_str()?, &b["input"], now)),
            _ => None,
        };
        content.as_array().into_iter().flatten().enumerate().filter_map(row).collect()
    }

    /// What came out of tools, on the rows of their calls.
    fn results(&self, content: &Value) -> Vec<Value> {
        let row = |b: &Value| {
            let id = b["tool_use_id"].as_str()?;
            let mut row = self.rows.iter().rev().find(|r| r["key"] == id)?.clone();
            row["result"] = json!(clean(words(&b["content"]).trim_end(), MOST_TOOL));
            if b["is_error"] == true {
                row["failed"] = json!(true);
            }
            Some(row)
        };
        content.as_array().into_iter().flatten().filter_map(row).collect()
    }

    /// Rows of a message from before we listened (`$.session.messages`).
    fn past(&mut self, m: &Value) -> Vec<Value> {
        let uuid = m["uuid"].as_str().map_or_else(|| self.key(), str::to_string);
        let text = m["text"].as_str().unwrap_or("");
        if m["role"] == "user" {
            return unwrapped(text).map(|(who, text)| json!({"key": uuid, "who": who, "text": text, "ts": 0.0})).into_iter().collect();
        }
        let (text, mut rows) = (clean(text, MOST_TEXT), Vec::new());
        // Which is what Claude Code has it say after it was closed in between.
        if !text.trim().is_empty() && text != "No response requested." {
            rows.push(json!({"key": uuid, "who": "claude", "text": text.trim_end(), "ts": 0.0}));
        }
        for t in m["toolUses"].as_array().into_iter().flatten() {
            let (Some(id), Some(name)) = (t["tool_use_id"].as_str(), t["tool"].as_str()) else { continue };
            let mut row = tool(id, name, &t["input"], 0.0);
            if let Some(result) = t["text"].as_str() {
                row["result"] = json!(clean(result.trim_end(), MOST_TOOL));
            }
            if t["isError"] == true {
                row["failed"] = json!(true);
            }
            rows.push(row);
        }
        rows
    }
}

fn tool(id: &str, name: &str, input: &Value, now: f64) -> Value {
    let (text, input) = asked(name, input);
    json!({"key": id, "who": "tool", "tool": called(name), "text": text, "input": input, "ts": now})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(events: &[Value]) -> Session {
        let mut s = Session::default();
        for (i, e) in events.iter().enumerate() {
            s.take(e, i as f64);
        }
        s
    }

    /// Who says what, in short.
    fn read(s: &Session) -> Vec<String> {
        s.rows.iter().map(|r| format!("{} {}", r["who"].as_str().unwrap(), r["text"].as_str().unwrap())).collect()
    }

    #[test]
    fn a_turn() {
        let mut s = Session::default();
        let prompt = s.take(&json!({"is": "prompt", "text": "Run the tests", "from": "composer"}), 1.0).unwrap();
        assert_eq!(prompt, json!({"rows": [{"key": "g1", "who": "you", "text": "Run the tests", "ts": 1.0}]}));
        assert_eq!(s.take(&json!({"is": "state", "status": "busy"}), 1.0), Some(json!({"state": "working"})));
        assert_eq!(s.take(&json!({"is": "text", "text": "I'll "}), 2.0), Some(json!({"write": "I'll "})));
        s.take(&json!({"is": "text", "text": "run them"}), 2.0);
        assert_eq!(s.whole()["write"], "I'll run them");
        let said = json!({"is": "row", "uuid": "u", "door": "response", "content": [{"type": "thinking", "thinking": "hm"}, {"type": "text", "text": "I'll run them.\n"}]});
        assert_eq!(s.take(&said, 3.0), Some(json!({"rows": [{"key": "u:1", "who": "claude", "text": "I'll run them.", "ts": 3.0}], "written": true})));
        let call = json!({"is": "row", "uuid": "v", "door": "response", "content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "cargo test\n--all", "description": "Run the tests"}}]});
        let row = s.take(&call, 4.0).unwrap()["rows"][0].clone();
        assert_eq!(row, json!({"key": "t1", "who": "tool", "tool": "Bash", "text": "Run the tests", "input": "cargo test\n--all", "ts": 4.0}));
        let result = json!({"is": "row", "uuid": "w", "door": "tool-result", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": [{"type": "text", "text": "3 failed\n"}], "is_error": true}]});
        let row = s.take(&result, 5.0).unwrap()["rows"][0].clone();
        assert_eq!((&row["key"], &row["result"], &row["failed"], &row["ts"]), (&json!("t1"), &json!("3 failed"), &json!(true), &json!(4.0)));
        assert_eq!(s.take(&json!({"is": "state", "status": "idle"}), 6.0), Some(json!({"state": "idle"})));
        assert_eq!(read(&s), ["you Run the tests", "claude I'll run them.", "tool Run the tests"]);
        assert!(s.whole()["write"].is_null());
    }

    #[test]
    fn it_asks() {
        let mut s = Session::default();
        // Another program may answer this: it asks the person once Claude Code says so.
        assert_eq!(s.take(&json!({"is": "ask", "tool": "Bash", "input": {"command": "rm -r old"}}), 1.0), None);
        assert!(s.whole()["ask"].is_null());
        assert_eq!(s.take(&json!({"is": "state", "status": "waiting", "waitingFor": "permission prompt"}), 1.0),
                   Some(json!({"state": "asks", "ask": {"tool": "Bash", "text": "rm -r old", "input": "rm -r old"}})));
        s.take(&json!({"is": "state", "status": "busy"}), 2.0);
        assert!(s.whole()["ask"].is_null());
        let other = s.take(&json!({"is": "state", "status": "waiting", "waitingFor": "dialog open"}), 3.0).unwrap();
        assert_eq!(other["ask"], json!({"text": "dialog open"}));
        let asked = s.take(&json!({"is": "ask", "tool": "AskUserQuestion", "input": {"questions": [{"question": "Red or blue?", "options": [{"label": "Red", "description": "warm"}, {"label": "Blue"}]}]}}), 4.0).unwrap();
        assert_eq!((&asked["ask"]["text"], &asked["ask"]["input"]), (&json!("Red or blue?"), &json!("1. Red: warm\n2. Blue")));
        assert_eq!(asked["ask"]["tool"], "Question");
        // One that was answered by another program is over with its result.
        let mut s = after(&[json!({"is": "ask", "tool": "Bash", "input": {"command": "ls"}}), json!({"is": "row", "uuid": "w", "door": "tool-result", "content": []})]);
        let other = s.take(&json!({"is": "state", "status": "waiting", "waitingFor": "dialog open"}), 3.0).unwrap();
        assert_eq!(other["ask"], json!({"text": "dialog open"}));
    }

    #[test]
    fn several_ask_at_once() {
        let ask = |n: u64, command: &str| json!({"is": "ask", "n": n, "whole": true, "tool": "Bash", "input": {"command": command}});
        let now = |v: Option<Value>| v.map(|v| (v["ask"]["id"].as_u64(), v["ask"]["text"].as_str().unwrap().to_string(), v["ask"]["more"].as_u64()));
        let waits = json!({"is": "state", "status": "waiting", "waitingFor": "permission prompt"});
        let over = |n: u64| json!({"is": "asked", "n": n});
        let free = |n: u64| json!({"is": "asked", "n": n, "here": true});
        let is = |id: Option<u64>, text: &str, more: Option<u64>| Some((id, text.to_string(), more));
        let mut s = after(&[ask(1, "one"), waits.clone()]);
        assert_eq!(now(s.take(&ask(2, "two"), 1.0)), is(Some(1), "one", Some(1)));
        assert_eq!(now(s.take(&over(1), 1.0)), is(Some(2), "two", None));
        assert_eq!(s.take(&over(1), 1.0), None);
        // Allowed here, but Claude Code still waits: that is for its terminal.
        assert_eq!(now(s.take(&free(2), 1.0)), is(None, "two", None));
        // First what can be answered here.
        assert_eq!(now(s.take(&ask(3, "three"), 1.0)), is(Some(3), "three", Some(1)));
        assert_eq!(now(s.take(&over(3), 1.0)), is(None, "two", None));
        assert_eq!(now(s.take(&ask(3, "three"), 1.0)), is(Some(3), "three", Some(1)));
        assert_eq!(now(s.take(&over(2), 1.0)), is(Some(3), "three", None));
        assert_eq!(now(s.take(&free(3), 1.0)), is(None, "three", None));
        // None is shown unless it waits; the plugin says which are over.
        s.take(&json!({"is": "state", "status": "busy"}), 2.0);
        assert!(s.whole()["ask"].is_null());
        assert_eq!(s.take(&over(3), 2.0), None);
        assert_eq!(s.take(&waits, 2.0).unwrap()["ask"], json!({"text": "permission prompt"}));
        // By the number that goes outside, and never one from before.
        s.first = 100;
        assert_eq!(now(s.take(&ask(1, "one"), 1.0)), is(Some(101), "one", None));
        assert_eq!(s.answer(&json!({"ask": 101, "allow": true, "always": "session"})), Some(json!({"do": "answer", "n": 1, "allow": true, "always": "session"})));
        // Once, and a gossipd that is started again doesn't offer it either.
        for id in [1, 101] {
            assert_eq!(s.answer(&json!({"ask": id, "allow": true})), None);
        }
        assert_eq!(now(s.now_asks()), is(None, "one", None));
        assert!(s.whole()["ask"]["id"].is_null());
        // The last one is over, but Claude Code hasn't said so yet: nothing else
        // is taken for it.
        assert_eq!(now(s.take(&over(1), 1.0)), is(None, "permission prompt", None));
        assert!(s.whole()["ask"]["id"].is_null(), "{}", s.whole()["ask"]);
        // In the order they came, also if Claude Code says later that it waits.
        let mut s = after(&[ask(1, "one"), ask(2, "two"), over(2)]);
        assert_eq!(now(s.take(&waits, 3.0)), is(Some(1), "one", None));
        // An agent in the background asks while Claude goes on.
        let mut s = after(&[json!({"is": "state", "status": "busy"}), ask(1, "one"), free(1), json!({"is": "state", "status": "idle"})]);
        assert_eq!(now(s.take(&waits, 3.0)), is(None, "one", None));
    }

    fn row(door: &str, uuid: &str, text: &str) -> Value {
        json!({"is": "row", "uuid": uuid, "door": door, "content": [{"type": "text", "text": text}]})
    }

    #[test]
    fn a_plan_is_called_one() {
        let plan = "\n# Greet them\n\n1. Write `hello.txt`\n";
        let mut s = after(&[json!({"is": "ask", "tool": "ExitPlanMode", "input": {"plan": plan, "planFilePath": "/p.md"}})]);
        let ask = &s.take(&json!({"is": "state", "status": "waiting", "waitingFor": "permission prompt"}), 1.0).unwrap()["ask"];
        assert_eq!((&ask["tool"], &ask["text"]), (&json!("Plan"), &json!("Greet them")));
        assert!(ask["input"].as_str().unwrap().contains("# Greet them\n\n1. Write") && !ask["input"].as_str().unwrap().contains("/p.md"));
    }

    /// Claude Code says that it is idle first, and then what there was.
    #[test]
    fn a_reply_that_was_stopped_is_there_once() {
        let mut s = after(&[json!({"is": "text", "text": "one two"}), json!({"is": "state", "status": "idle"}),
            row("response", "a", "one two"), row("note", "b", "[Request interrupted by user]"), row("note", "c", "<system-reminder>x</system-reminder>")]);
        assert_eq!((read(&s), s.whole().get("write")), (vec!["claude one two".to_string(), "note stopped".into()], None));
        // One that left no row is not the beginning of the next.
        s.take(&json!({"is": "text", "text": "lost"}), 3.0);
        s.take(&json!({"is": "state", "status": "idle"}), 3.0);
        assert_eq!(s.take(&json!({"is": "state", "status": "busy"}), 4.0), Some(json!({"state": "working", "written": true})));
        assert!(s.whole().get("write").is_none());
    }

    #[test]
    fn what_claude_code_wraps_is_unwrapped() {
        let task = "<task-notification>\n<task-id>b1</task-id>\n<summary>Background command \"Build it\" completed (exit code 0)</summary>\n</task-notification>";
        let paste = "\n\n<pasted_content id=\"446a\">\nline 0\n  line 1\n</pasted_content id=\"446a\">\n What is this?";
        let (ran, out) = ("<bash-input> ls</bash-input>", "<bash-stdout>a\nb</bash-stdout><bash-stderr>oh</bash-stderr>");
        let told = ["note Background command \"Build it\" completed (exit code 0)", "you line 0\n  line 1\n What is this?", "you ! ls\na\nb\noh"];
        let live = after(&[json!({"is": "prompt", "text": task, "from": "task-notification"}), json!({"is": "prompt", "text": paste, "from": "composer"}),
            row("command", "a", ran), row("command", "b", out), row("command", "c", "<command-name>/clear</command-name>"),
            row("compaction", "d", "Conversation compacted"), row("compaction", "e", "This session is being continued")]);
        assert_eq!(read(&live)[..3], told);
        assert_eq!(read(&live)[3..], ["note the conversation was made shorter"]);
        let said = |uuid: &str, text: &str| json!({"role": "user", "uuid": uuid, "text": text, "toolUses": []});
        let past = after(&[json!({"is": "past", "rows": [said("1", task), said("2", paste), said("3", ran), said("4", out)]})]);
        assert_eq!(read(&past), told);
        // A page's own tags are not the program's.
        let web = "<my-button> is not centred, why?";
        assert_eq!(read(&after(&[json!({"is": "past", "rows": [said("1", web), said("2", "<system-reminder>\nx\n</system-reminder>\n")]})])), [format!("you {web}")]);
        let (own, local) = ("<command-message>parrot</command-message>\n<command-name>/parrot</command-name>\n<command-args>hello you</command-args>",
            "<command-name>/compact</command-name>\n            <command-message>compact</command-message>\n            <command-args></command-args>");
        assert_eq!(read(&after(&[json!({"is": "past", "rows": [said("1", own), said("2", local)]})])), ["you /parrot hello you", "you /compact"]);
    }

    #[test]
    fn what_was_said_before() {
        let mut s = after(&[json!({"is": "prompt", "text": "Now", "from": "composer"})]);
        let all = s.take(&json!({"is": "past", "rows": [
            {"role": "user", "uuid": "a", "text": "Hi", "toolUses": []},
            {"role": "user", "uuid": "b", "text": "<system-reminder>x</system-reminder>", "toolUses": []},
            {"role": "user", "uuid": "b2", "text": "This session is being continued from a previous conversation that ran out of context. So:", "toolUses": []},
            {"role": "user", "uuid": "b3", "text": "Base directory for this skill: /x", "toolUses": []},
            {"role": "user", "uuid": "b4", "text": "<div> is not centred", "toolUses": []},
            {"role": "assistant", "uuid": "c", "text": "Hello", "toolUses": [{"tool_use_id": "t", "tool": "Read", "input": {"file_path": "/x/y"}, "text": "1"}]},
            {"role": "user", "uuid": "d", "text": "", "toolUses": [], "toolResults": [{}]},
            {"role": "assistant", "uuid": "e", "text": "No response requested.", "toolUses": []},
        ]}), 1.0).unwrap();
        assert_eq!((&all["fresh"], all["rows"].as_array().unwrap().len()), (&json!(true), 6));
        assert_eq!(read(&s), ["you Hi", "note the conversation was made shorter", "you <div> is not centred", "claude Hello", "tool /x/y", "you Now"]);
        assert_eq!((&s.rows[4]["input"], &s.rows[4]["result"]), (&json!("file_path: /x/y"), &json!("1")));
        // After /resume, and after /clear.
        s.take(&json!({"is": "text", "text": "half"}), 2.0);
        s.take(&json!({"is": "past", "fresh": true, "rows": [{"role": "user", "uuid": "z", "text": "Other", "toolUses": []}, {"role": "user", "uuid": "y", "text": "[Request interrupted by user for tool use]", "toolUses": []}]}), 2.0);
        assert_eq!((read(&s), s.whole().get("write")), (vec!["you Other".to_string(), "note stopped".into()], None));
        let none = s.take(&json!({"is": "past", "fresh": true, "rows": []}), 2.0).unwrap();
        assert_eq!(none["rows"], json!([]));
    }

    #[test]
    fn who_wrote_a_prompt() {
        let s = after(&[
            json!({"is": "prompt", "text": "from the phone", "from": "bridge"}),
            json!({"is": "prompt", "text": "  ", "from": "composer"}),
            json!({"is": "prompt", "text": "a task ended\nwith much text", "from": "task-notification"}),
            json!({"is": "row", "uuid": "c", "door": "compaction", "content": []}),
            json!({"is": "row", "uuid": "d", "door": "attachment", "content": [{"type": "text", "text": "x"}]}),
            json!({"is": "made up"}), json!(3),
        ]);
        assert_eq!(read(&s), ["you from the phone", "note a task ended", "note the conversation was made shorter"]);
    }

    /// What the person wrote in gossip is a row once it went in: where that is,
    /// nobody knows before.
    #[test]
    fn what_was_written_in_gossip() {
        let mut s = after(&[json!({"is": "prompt", "text": "Run it", "from": "composer"})]);
        assert_eq!(s.take(&json!({"is": "takes"}), 1.0), Some(json!({"takes": true})));
        let (order, news) = s.order("Also\u{1b} the docs\n");
        let order = order.unwrap();
        assert_eq!(order, json!({"do": "say", "n": 1, "text": "Also the docs"}));
        assert_eq!(news, json!({"waiting": ["Also the docs"]}));
        let (order, news) = s.order("/rename  the engine ");
        assert_eq!(order.unwrap(), json!({"do": "run", "n": 2, "command": "rename", "args": "the engine"}));
        assert_eq!(news["waiting"], json!(["Also the docs", "/rename  the engine"]));
        assert_eq!((&s.whole()["waiting"], &s.whole()["takes"]), (&news["waiting"], &json!(true)));

        s.take(&json!({"is": "row", "uuid": "u", "door": "response", "content": [{"type": "text", "text": "Running."}]}), 2.0);
        let news = s.take(&json!({"is": "in", "n": 1}), 3.0).unwrap();
        assert_eq!(news, json!({"rows": [{"key": "g2", "who": "you", "text": "Also the docs", "ts": 3.0}], "waiting": ["/rename  the engine"]}));
        s.take(&json!({"is": "in", "n": 2}), 4.0);
        // What a command says goes with it, as with `!`.
        s.take(&row("command", "a", "<command-name>/rename</command-name>\n<command-args>the engine</command-args>"), 4.0);
        s.take(&row("command", "b", "<local-command-stdout>\u{1b}[2mNamed\u{1b}[22m: the engine</local-command-stdout>"), 4.0);
        assert_eq!(read(&s), ["you Run it", "claude Running.", "you Also the docs", "you /rename  the engine\nNamed: the engine"]);
        assert_eq!(s.take(&json!({"is": "in", "n": 2}), 5.0), None);
        assert!(s.whole().get("waiting").is_none());
    }

    #[test]
    fn its_commands() {
        let mut s = Session::default();
        let all = json!([["compact", "Make it\nshorter\u{1b}[1m"], ["re\u{7}view", 3], [], "x", ["", "y"], ["/two words", "z"]]);
        let news = s.take(&json!({"is": "commands", "all": all}), 1.0).unwrap();
        assert_eq!(news, json!({"commands": [["compact", "Make it"], ["review", ""]]}));
        assert_eq!(s.whole()["commands"], news["commands"]);
    }

    #[test]
    fn what_did_not_go_in_is_still_there() {
        let mut s = Session::default();
        for text in ["/nosuch", "One", "Two\nlines"] {
            s.order(text);
        }
        s.take(&json!({"is": "out", "n": 1, "why": "gossip: $.command.run: no command named /nosuch in this session"}), 1.0);
        s.take(&json!({"is": "out", "n": 2, "why": "the session was stopped and nobody has sent input since"}), 1.0);
        let news = s.take(&json!({"is": "out", "n": 3}), 1.0).unwrap();
        assert_eq!((news["rows"].as_array().unwrap().len(), &news["waiting"]), (2, &json!([])));
        assert_eq!(read(&s), ["you /nosuch", "note not sent: no command named /nosuch in this session",
            "you One", "note not sent: it was stopped with Esc in its terminal. Write something there first",
            "you Two\nlines", "note not sent"]);
        // All of it, however long: there may be no other copy. And why, in full.
        let long = "字".repeat(200_000);
        s.order(&long);
        let why = "gossip: $.prompt.submit: UserPromptSubmit operation blocked by hook:\n\u{1b}[31mNo  secrets\u{1b}[0m\n in here";
        let news = s.take(&json!({"is": "out", "n": 4, "why": why}), 1.0).unwrap();
        assert!(news["rows"][0]["text"] == long);
        assert_eq!(news["rows"][1]["text"], "not sent: UserPromptSubmit operation blocked by hook: No secrets in here");
    }

    #[test]
    fn nothing_but_colours_is_nothing() {
        let mut s = Session::default();
        for text in ["\u{1b}[31m", "\0\0", " \n"] {
            assert_eq!(s.order(text), (None, Value::Null), "{text:?}");
        }
        assert!(s.whole().get("waiting").is_none());
    }

    #[test]
    fn what_is_a_command_and_what_only_begins_like_one() {
        let order = |text: &str| Session::default().order(text).0.unwrap();
        for (text, command, args) in [("/compact", "compact", ""), ("/superpowers:writing-plans a\nb", "superpowers:writing-plans", "a\nb"), ("/clear ", "clear", "")] {
            assert_eq!(order(text), json!({"do": "run", "n": 1, "command": command, "args": args}), "{text}");
        }
        // Claude Code takes none that begins with a slash, also after a blank.
        for text in ["/home/me/x is full", "/", "/ is the root", "//x", " /clear"] {
            assert_eq!(order(text), json!({"do": "say", "n": 1, "text": format!("\u{200b}{text}")}), "{text}");
        }
        assert_eq!(order("\n  a\n b")["text"], "  a\n b");
        // Which nobody has to see.
        let s = after(&[json!({"is": "past", "rows": [{"role": "user", "uuid": "a", "text": "\u{200b}/home/me/x is full", "toolUses": []}]})]);
        assert_eq!(read(&s), ["you /home/me/x is full"]);
    }

    #[test]
    fn it_was_stopped_from_gossip() {
        let mut s = Session::default();
        assert_eq!(s.take(&json!({"is": "stopped"}), 1.0).unwrap()["rows"][0], json!({"key": "g1", "who": "note", "text": "stopped", "ts": 1.0}));
        s.take(&json!({"is": "stopped", "why": "gossip: $.turn.abort: no turn is running (asked for x)"}), 1.0);
        s.take(&json!({"is": "stopped", "why": "made up"}), 1.0);
        assert_eq!(read(&s)[1..], ["note not stopped: Claude has not begun yet, or does what only its terminal can stop", "note not stopped: made up"]);
    }

    #[test]
    fn nothing_gets_too_long_or_moves_the_cursor() {
        let long = "\u{e9}".repeat(MOST_TEXT);
        let mut s = after(&[
            json!({"is": "prompt", "text": "a\u{1b}[2J\u{9b}1mb\r\n\tc", "from": "composer"}),
            json!({"is": "row", "uuid": "u", "door": "response", "content": [{"type": "text", "text": long}, {"type": "tool_use", "id": "t", "name": "Write", "input": {"content": long}}]}),
        ]);
        assert_eq!(s.rows[0]["text"], "ab\n\tc");
        assert!(s.rows[1]["text"].as_str().unwrap().len() <= MOST_TEXT + 3);
        assert!(s.rows[2]["input"].as_str().unwrap().len() <= MOST_TOOL + 3);
        assert!(s.rows[2]["text"].as_str().unwrap().len() <= MOST_LINE + 3);
        for i in 0..MOST_ROWS + 9 {
            s.take(&json!({"is": "prompt", "text": i.to_string(), "from": "composer"}), 1.0);
        }
        assert_eq!(s.rows.len(), MOST_ROWS);
    }
}
