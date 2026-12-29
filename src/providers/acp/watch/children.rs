//! A synthetic snapshot replaces provider-owned files. Keep just the
//! launch IDs that are still working, never inbox text or tool arguments.
use super::*;

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && Uuid::parse_str(id)
            .ok()
            .is_none_or(|parsed| parsed.to_string() == id)
}

fn inbox<'a>(records: &'a Value, id: &str) -> Option<&'a [Value]> {
    let Some(value) = records["messages"].get(id) else {
        return Some(&[]);
    };
    let messages = value.as_array()?;
    (messages.len() <= 256 && messages.iter().all(Value::is_object)).then_some(messages.as_slice())
}

fn awake(entry: &Value) -> bool {
    entry["killed"] != true
        && !matches!(string(&entry["wake_mode"]), "mentions" | "anything")
        && ["desired_state", "phase"]
            .iter()
            .all(|key| !matches!(string(&entry[*key]), "KILLED" | "STOPPED"))
}

fn working(root: &str, records: &Value, launches: &HashSet<Value>) -> HashSet<Value> {
    let mut work = HashSet::new();
    let Some(children) = records["subagents"]
        .as_object()
        .filter(|map| map.len() <= 64)
    else {
        return work;
    };
    if launches.is_empty() || !valid_id(root) {
        return work;
    }
    let reports = inbox(records, root);
    let members = records["members"].as_object();
    for (child, record) in children {
        if !valid_id(child)
            || record["state"] == "SUBAGENT_STATE_KILLED"
            || record["conversationId"]
                .as_str()
                .is_some_and(|id| id != child)
        {
            continue;
        }
        // Board notices can arrive while a member is working. For a
        // non-member, a report or an unreadable inbox ends the wait.
        let member = members.and_then(|map| {
            map.values()
                .find(|m| m["conversation_id"] == child.as_str())
        });
        let active = match member {
            Some(entry) => awake(entry),
            None => reports.is_some_and(|messages| {
                !messages.iter().any(|m| {
                    let sender = if m["sender"] == "system" {
                        &m["sourceMetadata"]["conversationId"]
                    } else {
                        &m["sender"]
                    };
                    sender == child.as_str()
                })
            }),
        };
        if !active {
            continue;
        }
        let swarm = Value::String(format!("swarm:{child}"));
        if launches.contains(&swarm) {
            work.insert(swarm);
        }
        for message in inbox(records, child).unwrap_or_default() {
            let call = &message["sourceMetadata"]["tool"]["toolCall"];
            if message["sender"] == root
                && matches!(string(&call["name"]), "invoke_subagent" | "swarm")
                && call["id"].is_string()
                && launches.contains(&call["id"])
            {
                work.insert(call["id"].clone());
            }
        }
    }
    work
}

impl Watch {
    pub(in crate::providers::acp) fn children(&mut self, root: &str, records: &Value) {
        let active = working(root, records, &self.launches);
        if active.len() < self.active_children.len() && self.hold == Some(Reply::Finished) {
            self.hold = Some(Reply::Waiting);
        }
        self.active_children = active;
    }
}
