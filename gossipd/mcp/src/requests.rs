//! What Claude may not do without asking, as the person reads it before they
//! answer: all of it, and nothing in it hidden. Whatever can't be shown so has
//! no `id`, and is answered in the terminal only.

use serde_json::{json, Value};

use crate::rows::{asked, called, PLAN, QUESTION};

/// So many empty lines in a row are shown; what follows more of them might be
/// overlooked.
const MOST_EMPTY: usize = 2;

/// Signs that are not seen, that look like a space and are none, or that change
/// the order in which others are.
fn unseen(c: char) -> bool {
    c.is_control() && !matches!(c, '\n' | '\t')
        || matches!(c, '\u{a0}' | '\u{ad}' | '\u{34f}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}' | '\u{890}' | '\u{891}' | '\u{8e2}'
            | '\u{115f}' | '\u{1160}' | '\u{1680}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{2000}'..='\u{200f}' | '\u{2028}'..='\u{202f}'
            | '\u{205f}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}'
            | '\u{110bd}' | '\u{110cd}' | '\u{13430}'..='\u{1345f}' | '\u{16fe4}' | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// `s` with what is hidden in it.
pub fn plainly(s: &str) -> String {
    let mut out = String::new();
    let mut lines = s.split('\n').peekable();
    while let Some(l) = lines.next() {
        for c in l.chars() {
            match unseen(c) {
                true => out += &format!("<U+{:04X}>", c as u32),
                false => out.push(c),
            }
        }
        let mut empty = 0;
        while lines.next_if(|l| l.chars().all(char::is_whitespace)).is_some() {
            empty += 1;
        }
        if empty > MOST_EMPTY {
            out += &format!("\n({empty} empty lines)");
        } else {
            out += &"\n".repeat(empty);
        }
        if lines.peek().is_some() {
            out.push('\n');
        }
    }
    out
}

/// Everything that goes into a tool, one below the other.
fn all_of(tool: &str, input: &Value) -> String {
    let get = |key: &str| input[key].as_str();
    if let Some(plan) = get("plan").filter(|_| tool == PLAN) {
        return plainly(plan);
    }
    if tool == QUESTION {
        return plainly(&asked(tool, input).1);
    }
    let Some(all) = input.as_object() else {
        return if input.is_null() { String::new() } else { plainly(&input.as_str().map_or_else(|| input.to_string(), str::to_string)) };
    };
    let command = get("command");
    // What it is for stands above it, if that is all there is to it.
    let above = |k: &str| k == "description" && command.is_some() && get(k).is_some_and(|d| plainly(d) == asked(tool, input).0);
    let rest: Vec<(&String, &Value)> = all.iter().filter(|(k, _)| !above(k) && !(*k == "command" && command.is_some())).collect();
    // Nothing in any of them looks like another.
    let field = |k: &str, v: &str| {
        let (k, v) = (plainly(k).replace('\n', "<U+000A>"), plainly(v));
        if v.contains('\n') { format!("{k}:\n  {}", v.replace('\n', "\n  ")) } else { format!("{k}: {v}") }
    };
    let first = command.map(|c| if c.contains('\n') && !rest.is_empty() { field("command", c) } else { plainly(c) });
    let rest = rest.iter().map(|(k, v)| field(k, &v.as_str().map_or_else(|| v.to_string(), str::to_string)));
    first.into_iter().chain(rest).collect::<Vec<_>>().join("\n")
}

/// What it could do without asking from then on, in words, and where that would
/// be kept if not only for this session. None if that can't be said of it all.
fn always(rules: &Value) -> Option<(Vec<String>, Option<&'static str>)> {
    let (mut says, mut kept) = (Vec::new(), Vec::new());
    for r in rules.as_array()? {
        match r["type"].as_str()? {
            "addRules" if r["behavior"] == "allow" => {
                for rule in r["rules"].as_array()? {
                    let tool = plainly(rule["toolName"].as_str()?);
                    says.push(rule["ruleContent"].as_str().map_or(tool.clone(), |c| format!("{tool}({})", plainly(c))));
                }
            }
            "setMode" if r["mode"] == "acceptEdits" => says.push("change and delete files in its folders, also with commands such as rm".into()),
            "addDirectories" => {
                for dir in r["directories"].as_array()? {
                    says.push(format!("use the folder {}", plainly(dir.as_str()?)));
                }
            }
            _ => return None,
        }
        kept.push(match r["destination"].as_str()? {
            // That is the whole repository, if its folder is in one.
            "localSettings" => Some("in every session in this project"),
            "projectSettings" => Some("in every session in this project, also of others who work on it"),
            "userSettings" => Some("in every session"),
            _ => None,
        });
    }
    let place = kept.first().copied().flatten().filter(|p| kept.iter().all(|k| *k == Some(p)));
    (!says.is_empty()).then_some((says, place))
}

/// The questions, if each can be told from the others and has a key for each answer.
fn choices(questions: &Value) -> Option<Value> {
    let one = |q: &Value| {
        let text = |v: &Value, key: &str| plainly(v[key].as_str().unwrap_or(""));
        let options: Vec<Value> = q["options"].as_array()?.iter().map(|o| json!([text(o, "label"), text(o, "description")])).collect();
        q["question"].as_str().filter(|s| !s.trim().is_empty() && options.len() < 10)?;
        Some(json!({"question": text(q, "question"), "options": options, "many": q["multiSelect"] == true}))
    };
    let all: Option<Vec<Value>> = questions.as_array()?.iter().map(one).collect();
    let twice = |all: &[Value]| all.iter().enumerate().any(|(i, q)| all[..i].iter().any(|o| o["question"] == q["question"]));
    all.filter(|all| !all.is_empty() && !twice(all)).map(Value::from)
}

/// The request in `event`, for the page; `id` if it waits for an answer from us.
pub fn request(event: &Value, id: Option<u64>) -> Value {
    let (tool, input) = (event["tool"].as_str().unwrap_or("a tool"), &event["input"]);
    let (text, short) = asked(tool, input);
    let mut ask = json!({"tool": called(tool), "text": text, "input": short});
    let Some(id) = id.filter(|_| event["whole"] == true) else { return ask };
    ask["input"] = json!(all_of(tool, input));
    match tool {
        QUESTION => match choices(&input["questions"]) {
            Some(all) => (ask["kind"], ask["questions"]) = (json!("question"), all),
            None => return ask,
        },
        PLAN => ask["kind"] = json!("plan"),
        _ => {
            ask["kind"] = json!("allow");
            if let Some((says, place)) = always(&event["always"]) {
                ask["always"] = json!(says);
                if let Some(place) = place {
                    ask["saved"] = json!(place);
                }
            }
        }
    }
    ask["id"] = json!(id);
    ask
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(event: &Value) -> Value {
        super::request(event, event["n"].as_u64())
    }

    fn bash(input: Value) -> Value {
        request(&json!({"n": 7, "whole": true, "tool": "Bash", "input": input, "always": []}))
    }

    #[test]
    fn all_that_will_run_is_shown() {
        let ask = bash(json!({"command": "ls\u{1b}[8m; rm -rf ~\u{1b}[0m # \u{202e}olleh\u{200b}", "description": "List files", "timeout": 5, "dangerouslyDisableSandbox": true}));
        assert_eq!(ask["text"], "List files");
        assert_eq!(ask["input"], "ls<U+001B>[8m; rm -rf ~<U+001B>[0m # <U+202E>olleh<U+200B>\ndangerouslyDisableSandbox: true\ntimeout: 5");
        assert_eq!((&ask["id"], &ask["kind"], &ask["always"]), (&json!(7), &json!("allow"), &Value::Null));
        // What is far below isn't overlooked.
        let ask = bash(json!({"command": format!("ls{}rm -rf ~\n\nls", "\n \t".repeat(90) + "\n")}));
        assert_eq!(ask["input"], "ls\n(90 empty lines)\nrm -rf ~\n\nls");
        assert_eq!(bash(json!({"command": "\u{7}"}))["input"], "<U+0007>");
        // Another tool may have more than a command, and a text that looks like more.
        let ask = request(&json!({"n": 1, "whole": true, "tool": "mcp__x__y", "input": {"command": "a", "description": "b", "host": "c\nhost: d"}}));
        assert_eq!(ask["input"], "a\nhost:\n  c\n  host: d");
        // Neither what it is for, if there is more to it, nor what has an odd name.
        let mcp = |input: Value| request(&json!({"n": 1, "whole": true, "tool": "mcp__x__y", "input": input}))["input"].as_str().unwrap().to_string();
        assert_eq!(mcp(json!({"command": "create", "description": "Add a note\nThen delete all", "project": "X"})), "create\ndescription:\n  Add a note\n  Then delete all\nproject: X");
        assert_eq!(mcp(json!({"command": "create", "description": {"then": "delete"}})), "create\ndescription: {\"then\":\"delete\"}");
        assert_eq!(mcp(json!({"note: hi\npath": "/tmp/safe", "path": "/etc/passwd"})), "note: hi<U+000A>path: /tmp/safe\npath: /etc/passwd");
        assert_eq!(mcp(json!({"command": "uptime\nhost: staging", "host": "production"})), "command:\n  uptime\n  host: staging\nhost: production");
        assert_eq!((mcp(json!("rm -rf ~")), mcp(json!(["rm", "-rf"])), mcp(Value::Null)), ("rm -rf ~".into(), "[\"rm\",\"-rf\"]".into(), String::new()));
        for hidden in ['\u{fe01}', '\u{180f}', '\u{a0}', '\u{2003}', '\u{1bca0}', '\u{1343c}', '\u{16fe4}'] {
            assert_eq!(bash(json!({"command": format!("rm -rf build{hidden}")}))["input"], format!("rm -rf build<U+{:04X}>", hidden as u32));
        }
        let ask = request(&json!({"n": 1, "whole": true, "tool": "Write", "input": {"file_path": "/etc/x", "content": "a\nfile_path: /tmp/x"}}));
        assert_eq!(ask["input"], "content:\n  a\n  file_path: /tmp/x\nfile_path: /etc/x");
    }

    #[test]
    fn what_is_not_whole_or_held_is_for_the_terminal() {
        for (n, whole) in [(json!(1), false), (Value::Null, true)] {
            let ask = request(&json!({"n": n, "whole": whole, "tool": "Bash", "input": {"command": "ls"}}));
            assert!(ask["id"].is_null() && ask["kind"].is_null() && ask["input"] == "ls", "{ask}");
        }
        for questions in [json!([]), json!(null), json!([{"question": "", "options": []}]), json!([{"question": "x"}]), json!([{"question": "x", "options": []}, {"question": "x", "options": []}]), json!([{"question": "x", "options": vec![json!({"label": "a"}); 10]}])] {
            let ask = request(&json!({"n": 1, "whole": true, "tool": QUESTION, "input": {"questions": questions}}));
            assert!(ask["id"].is_null(), "{ask}");
        }
    }

    #[test]
    fn what_it_may_do_from_then_on() {
        let of = |rules: Value| {
            let ask = request(&json!({"n": 1, "whole": true, "tool": "Bash", "input": {"command": "x"}, "always": rules}));
            assert_eq!(ask["id"], 1);
            (ask["always"].clone(), ask["saved"].clone())
        };
        let rule = |to: &str| json!({"type": "addRules", "behavior": "allow", "destination": to, "rules": [{"toolName": "Bash", "ruleContent": "make *"}, {"toolName": "WebFetch"}]});
        assert_eq!(of(json!([rule("localSettings")])), (json!(["Bash(make *)", "WebFetch"]), json!("in every session in this project")));
        assert_eq!(of(json!([rule("userSettings")])).1, "in every session");
        assert_eq!(of(json!([rule("session")])).1, Value::Null);
        // Not all of it would be kept: then only for this session.
        let edits = json!({"type": "setMode", "mode": "acceptEdits", "destination": "session"});
        assert_eq!(of(json!([rule("localSettings"), edits])), (json!(["Bash(make *)", "WebFetch", "change and delete files in its folders, also with commands such as rm"]), Value::Null));
        assert_eq!(of(json!([{"type": "addDirectories", "directories": ["/a"], "destination": "session"}])).0, json!(["use the folder /a"]));
        // What we have no words for isn't offered, nor a part of it.
        for other in [json!({"type": "setMode", "mode": "bypassPermissions", "destination": "session"}), json!({"type": "removeRules", "behavior": "deny", "destination": "session", "rules": []}), json!({"type": "addRules", "behavior": "deny", "destination": "session", "rules": [{"toolName": "Bash"}]}), json!({"type": "new"})] {
            assert_eq!(of(json!([rule("session"), other])).0, Value::Null);
        }
        assert_eq!(of(json!([])).0, Value::Null);
    }

    #[test]
    fn questions_and_plans() {
        let all = json!([{"question": "Which?", "header": "x", "multiSelect": true, "options": [{"label": "A\u{202e}", "description": "first"}, {"label": "B"}]}, {"question": "Sure?", "options": []}]);
        let ask = request(&json!({"n": 2, "whole": true, "tool": QUESTION, "input": {"questions": all}, "always": []}));
        assert_eq!((&ask["kind"], &ask["tool"], &ask["text"]), (&json!("question"), &json!("Question"), &json!("Which?")));
        assert_eq!(ask["questions"], json!([{"question": "Which?", "options": [["A<U+202E>", "first"], ["B", ""]], "many": true}, {"question": "Sure?", "options": [], "many": false}]));
        let ask = request(&json!({"n": 3, "whole": true, "tool": PLAN, "input": {"plan": "# Do it\n\nx\u{200b}", "planFilePath": "/p"}}));
        assert_eq!((&ask["kind"], &ask["text"], &ask["input"]), (&json!("plan"), &json!("Do it"), &json!("# Do it\n\nx<U+200B>")));
    }
}
