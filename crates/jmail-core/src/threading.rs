//! Conversation (thread) construction.
//!
//! Conversations are reconstructed from the `Message-ID`, `In-Reply-To`, and
//! `References` headers within each account.

use std::collections::HashMap;

/// Normalise a `Message-ID` header value: strip surrounding angle brackets,
/// whitespace and any leading/trailing noise such as `<>` in a References list.
pub fn normalize_message_id(raw: &str) -> String {
    let raw = raw.trim();
    let raw = raw.trim_start_matches('<');
    // The id may be followed by another `<...>` in a References list; keep only
    // up to the closing angle bracket.
    let raw = raw.split('>').next().unwrap_or(raw);
    raw.trim().trim_matches('<').trim().to_string()
}

/// The threading-relevant headers of one message.
#[derive(Debug, Clone)]
pub struct ThreadInput {
    pub id: i64,
    pub message_id: String,
    pub in_reply_to: String,
    pub references: Vec<String>,
}

/// Assign a conversation key to every message.
///
/// Link copies with the same `Message-ID` and messages with a common ancestor
/// in `In-Reply-To` or `References`, including ancestors outside the cache.
/// Each thread is keyed by the `Message-ID` of a root message in the cache,
/// or `local-<id>` when that message has no `Message-ID`.
pub fn assign_threads(messages: &[ThreadInput]) -> HashMap<i64, String> {
    let mut parent: Vec<usize> = (0..messages.len()).collect();

    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    fn union(parent: &mut [usize], a: usize, b: usize) {
        let (ra, rb) = (find(parent, a), find(parent, b));
        if ra != rb {
            // Keep the smaller root so the canonical thread owner is stable.
            let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
            parent[hi] = lo;
        }
    }

    // Message-ID -> first index that declares it.
    let mut by_message_id: HashMap<String, usize> = HashMap::new();
    for (index, message) in messages.iter().enumerate() {
        let id = normalize_message_id(&message.message_id);
        if !id.is_empty() {
            let first = *by_message_id.entry(id).or_insert(index);
            union(&mut parent, first, index);
        }
    }

    // Replies to a missing message can still share a thread with each other.
    let mut missing_ancestors = HashMap::new();
    let mut linked = vec![false; messages.len()];
    for (index, message) in messages.iter().enumerate() {
        for candidate in std::iter::once(&message.in_reply_to).chain(&message.references) {
            let parent_id = normalize_message_id(candidate);
            if parent_id.is_empty() {
                continue;
            }
            if let Some(&parent_index) = by_message_id.get(&parent_id) {
                if parent_index != index {
                    union(&mut parent, index, parent_index);
                    linked[index] = true;
                }
            } else {
                let first_reply = *missing_ancestors.entry(parent_id).or_insert(index);
                union(&mut parent, index, first_reply);
            }
        }
    }

    // Canonical owner per component: the message that itself has no parent in
    // the component (the start of the reply chain), then the lowest message id
    // so the choice is deterministic. `linked` marks messages that resolved a
    // parent, so `!linked` are the roots.
    let mut owner_of: HashMap<usize, usize> = HashMap::new();
    for index in 0..messages.len() {
        let root = find(&mut parent, index);
        let is_root = !linked[index];
        match owner_of.get(&root).copied() {
            None => {
                owner_of.insert(root, index);
            }
            Some(current) => {
                let replace = match (!linked[current], is_root) {
                    (false, true) => true,
                    (true, false) => false,
                    _ => messages[index].id < messages[current].id,
                };
                if replace {
                    owner_of.insert(root, index);
                }
            }
        }
    }

    let mut assignment = HashMap::with_capacity(messages.len());
    for (index, message) in messages.iter().enumerate() {
        let root = find(&mut parent, index);
        let owner = &messages[owner_of[&root]];
        let key = {
            let id = normalize_message_id(&owner.message_id);
            if id.is_empty() {
                format!("local-{}", owner.id)
            } else {
                id
            }
        };
        assignment.insert(message.id, key);
    }
    assignment
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: i64, message_id: &str, in_reply_to: &str, references: &[&str]) -> ThreadInput {
        ThreadInput {
            id,
            message_id: message_id.to_string(),
            in_reply_to: in_reply_to.to_string(),
            references: references.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn normalizes_message_ids() {
        assert_eq!(normalize_message_id("<a@b>"), "a@b");
        assert_eq!(normalize_message_id("  <a@b>  "), "a@b");
        assert_eq!(normalize_message_id("<a@b> <c@d>"), "a@b");
        assert_eq!(normalize_message_id("a@b"), "a@b");
    }

    #[test]
    fn groups_a_reply_chain() {
        let messages = [
            message(1, "root@x", "", &[]),
            message(2, "reply@x", "<root@x>", &["<root@x>"]),
            message(3, "deep@x", "<reply@x>", &["<root@x>", "<reply@x>"]),
        ];
        let threads = assign_threads(&messages);
        assert_eq!(threads[&1], "root@x");
        assert_eq!(threads[&2], "root@x");
        assert_eq!(threads[&3], "root@x");
    }

    #[test]
    fn links_out_of_order_replies() {
        // The reply is cached before its parent.
        let messages = [
            message(1, "reply@x", "<parent@x>", &["<parent@x>"]),
            message(2, "parent@x", "", &[]),
        ];
        let threads = assign_threads(&messages);
        assert_eq!(threads[&1], "parent@x");
        assert_eq!(threads[&2], "parent@x");
    }

    #[test]
    fn merges_branches_that_share_a_parent() {
        let messages = [
            message(1, "root@x", "", &[]),
            message(2, "a@x", "<root@x>", &["<root@x>"]),
            message(3, "b@x", "<a@x>", &["<a@x>"]),
            message(4, "c@x", "<b@x>", &["<b@x>"]),
        ];
        let threads = assign_threads(&messages);
        assert!(threads.values().all(|t| t == "root@x"));
    }

    #[test]
    fn keeps_replies_together_when_a_parent_is_missing() {
        let messages = [
            message(1, "a@x", "<missing@x>", &[]),
            message(2, "b@x", "", &["<missing@x>"]),
            message(3, "c@x", "<elsewhere@x>", &[]),
        ];
        let threads = assign_threads(&messages);
        assert_eq!(threads[&1], threads[&2]);
        assert_ne!(threads[&1], threads[&3]);
    }

    #[test]
    fn keeps_copies_with_the_same_message_id_together() {
        let messages = [
            message(1, "a@x", "", &[]),
            message(2, "a@x", "", &[]),
            message(3, "b@x", "", &[]),
        ];
        let threads = assign_threads(&messages);
        assert_eq!(threads[&1], threads[&2]);
        assert_ne!(threads[&1], threads[&3]);
    }
}
