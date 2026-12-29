use crate::Concurrency;
use inference::llm::{Message, Part};
use serde::Deserialize;
use std::{collections::BTreeSet, num::NonZeroUsize};

#[derive(Clone, Copy, Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    Truncate,
    Error,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub concurrency: Concurrency,
    pub max_tokens: Option<NonZeroUsize>,
    pub reserve_tokens: Option<NonZeroUsize>,
    pub strategy: Strategy,
    pub compact_threshold: f64,
    pub compact_target: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            concurrency: Concurrency::default(),
            max_tokens: None,
            reserve_tokens: None,
            strategy: Strategy::Truncate,
            compact_threshold: 0.8,
            compact_target: 0.5,
        }
    }
}

#[derive(Clone, Copy, serde::Serialize)]
pub struct Window {
    pub capacity: usize,
    pub reserved: usize,
    strategy: Strategy,
    threshold: usize,
    target: usize,
}

impl Settings {
    pub fn resolve(self, model: Option<NonZeroUsize>) -> Option<Window> {
        let capacity = self.max_tokens.or(model).map_or(8192, NonZeroUsize::get);
        let reserved = self
            .reserve_tokens
            .map_or(capacity.div_ceil(5), NonZeroUsize::get);
        if model.is_some_and(|m| capacity > m.get())
            || reserved >= capacity
            || !(0.0 < self.compact_target
                && self.compact_target < self.compact_threshold
                && self.compact_threshold <= 1.0)
        {
            return None;
        }
        let input = (capacity - reserved) as f64;
        Some(Window {
            capacity,
            reserved,
            strategy: self.strategy,
            threshold: (input * self.compact_threshold).ceil() as usize,
            target: (input * self.compact_target) as usize,
        })
    }
}

// shortcut: approximate UTF-8 bytes and media size until model tokenizers are available.
fn estimate(message: &Message) -> usize {
    let bytes = match message {
        Message::Text { content, .. } => content.len(),
        Message::Tool { id, content } => id.len() + content.len(),
        Message::Calls { content, calls } => {
            content.as_ref().map_or(0, String::len)
                + calls
                    .iter()
                    .map(|c| {
                        24 + c.id.len()
                            + c.name.len()
                            + serde_json::to_vec(&c.arguments).unwrap().len()
                    })
                    .sum::<usize>()
        }
        Message::UserParts(parts) => parts
            .iter()
            .map(|part| match part {
                Part::Text(text) => text.len(),
                Part::Media { data, .. } => 768 + data.len().div_ceil(64),
            })
            .sum(),
    };
    4 + text_tokens(bytes)
}

pub fn text_tokens(bytes: usize) -> usize {
    bytes.div_ceil(3)
}

pub struct Entry {
    pub message: Message,
    /// The prompt builder pins the original assignment and mandatory instructions.
    pub pinned: bool,
}

pub struct Plan {
    pub messages: Vec<Message>,
    pub before: usize,
    pub used: usize,
    pub warning: bool,
    /// Half-open ranges omitted from the original message list.
    pub removed: Vec<(usize, usize)>,
}

impl Window {
    /// Add optional data only to the outgoing copy of the user's message.
    pub fn include_data(self, plan: &mut Plan, data: String) {
        if data.is_empty() {
            return;
        }
        for message in plan.messages.iter_mut().rev() {
            let before = estimate(message);
            match message {
                Message::Text { role, content } if role == "user" => content.insert_str(0, &data),
                Message::UserParts(parts) => parts.insert(0, Part::Text(data)),
                _ => continue,
            }
            let delta = estimate(message) - before;
            plan.used += delta;
            plan.before += delta;
            plan.warning |= plan.before >= self.threshold;
            break;
        }
    }

    /// The current call group is pinned. Reserve space for its remaining results
    /// after dropping every group that ordinary truncation may remove.
    pub fn tool_result_bytes(
        mut self,
        entries: Vec<Entry>,
        options: &serde_json::Value,
        id: &str,
        pending: &[inference::llm::ToolCall],
    ) -> usize {
        if self.strategy == Strategy::Error {
            return usize::MAX;
        }
        self.threshold = 0;
        self.target = 0;
        let mut tokens =
            (self.capacity - self.reserved).saturating_sub(self.fit(entries, options).used);
        let minimum = crate::limits::MIN_TOOL_RESULT_BYTES as usize;
        for call in pending {
            tokens = tokens.saturating_sub(4 + (call.id.len() + minimum).div_ceil(3));
        }
        tokens
            .saturating_sub(4)
            .saturating_mul(3)
            .saturating_sub(id.len())
            .max(minimum)
    }

    pub fn fit(self, entries: Vec<Entry>, options: &serde_json::Value) -> Plan {
        let latest = entries.iter().rposition(|e| match &e.message {
            Message::UserParts(_) => true,
            Message::Text { role, .. } => role == "user",
            _ => false,
        });
        let sizes: Vec<_> = entries.iter().map(|e| estimate(&e.message)).collect();
        let before = 3 + options.to_string().len().div_ceil(3) + sizes.iter().sum::<usize>();
        let warning = before >= self.threshold;
        let mut used = before;
        let mut removed = Vec::new();
        let mut keep = vec![true; entries.len()];
        if warning && self.strategy == Strategy::Truncate {
            let mut start = 0;
            while start < entries.len() && used > self.target {
                let mut end = start + 1;
                let protected = match &entries[start].message {
                    Message::Calls { calls, .. } => {
                        // Leave malformed groups for the chat adapter to reject.
                        let mut pending: BTreeSet<_> = calls.iter().map(|c| &c.id).collect();
                        let mut invalid = calls.is_empty() || pending.len() != calls.len();
                        while let Some(Entry {
                            message: Message::Tool { id, .. },
                            ..
                        }) = entries.get(end)
                        {
                            invalid |= !pending.remove(id);
                            end += 1;
                        }
                        invalid || !pending.is_empty()
                    }
                    Message::Tool { .. } => true,
                    Message::Text { role, .. } => role == "system",
                    Message::UserParts(_) => false,
                };
                if !protected
                    && latest != Some(start)
                    && !entries[start..end].iter().any(|e| e.pinned)
                {
                    removed.push((start, end));
                    keep[start..end].fill(false);
                    used -= sizes[start..end].iter().sum::<usize>();
                }
                start = end;
            }
        }
        let messages = entries
            .into_iter()
            .zip(keep)
            .filter_map(|(e, k)| k.then_some(e.message))
            .collect();
        Plan {
            messages,
            before,
            used,
            warning,
            removed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(role: &str, len: usize) -> Entry {
        Entry {
            message: Message::Text {
                role: role.into(),
                content: "x".repeat(len),
            },
            pinned: false,
        }
    }

    #[test]
    fn protects_instructions_pinned_assignment_and_latest_user_even_above_target() {
        let w = Settings::default().resolve(40.try_into().ok()).unwrap();
        assert_eq!((w.capacity, w.reserved), (40, 8));
        let mut original = text("user", 6);
        original.pinned = true;
        let entries = vec![
            text("system", 6),
            original,
            text("assistant", 24),
            text("user", 6),
        ];
        let p = w.fit(entries, &json!({}));
        assert_eq!((p.before, p.used, p.messages.len()), (34, 22, 3));
        assert!(p.warning);
        assert_eq!(p.removed, [(2, 3)]);
    }

    #[test]
    fn result_budget_fits_remaining_calls_after_removing_history() {
        let w = Settings::default().resolve(400.try_into().ok()).unwrap();
        let calls = ["a", "second"].map(|id| inference::llm::ToolCall {
            id: id.into(),
            name: "lookup".into(),
            arguments: Default::default(),
        });
        let entries = || {
            vec![
                text("assistant", 3000),
                text("user", 15),
                Entry {
                    message: Message::Calls {
                        content: None,
                        calls: calls.to_vec(),
                    },
                    pinned: true,
                },
            ]
        };
        let options = json!({"tools":["lookup"]});
        let bytes = w.tool_result_bytes(entries(), &options, "a", &calls[1..]);
        assert!(bytes > 128);
        let mut group = entries();
        for (id, len) in [("a", bytes), ("second", 128)] {
            group.push(Entry {
                message: Message::Tool {
                    id: id.into(),
                    content: "x".repeat(len),
                },
                pinned: false,
            });
        }
        let plan = w.fit(group, &options);
        assert_eq!(plan.used, w.capacity - w.reserved);
        assert_eq!(plan.messages.len(), 4);
    }

    #[test]
    fn tool_results_are_atomic_even_when_pinned_or_incomplete() {
        let w = Settings::default().resolve(60.try_into().ok()).unwrap();
        for (pin, results, expected) in [
            (false, &["b", "a"][..], 1),
            (true, &["b", "a"], 4),
            (false, &["b"], 3),
            (false, &["b", "other"], 4),
            (false, &["b", "b"], 4),
        ] {
            let calls = ["a", "b"].map(|id| inference::llm::ToolCall {
                id: id.into(),
                name: "lookup".into(),
                arguments: Default::default(),
            });
            let mut entries = vec![Entry {
                message: Message::Calls {
                    content: None,
                    calls: calls.into(),
                },
                pinned: false,
            }];
            for id in results {
                entries.push(Entry {
                    message: Message::Tool {
                        id: id.to_string(),
                        content: "x".repeat(90),
                    },
                    pinned: pin && *id == "a",
                });
            }
            entries.push(text("user", 1));
            let p = w.fit(entries, &json!({}));
            assert_eq!(p.messages.len(), expected);
            assert_eq!(p.used < p.before, expected == 1);
        }
    }

    #[test]
    fn error_preserves_history_and_counts_options_and_media() {
        let w = Settings {
            strategy: Strategy::Error,
            ..Default::default()
        }
        .resolve(100.try_into().ok())
        .unwrap();
        let media = Part::Media {
            kind: "image".into(),
            mime_type: "image/png".into(),
            data: vec![0; 128].into(),
        };
        let p = w.fit(
            vec![
                text("assistant", 3),
                Entry {
                    message: Message::UserParts(vec![media]),
                    pinned: false,
                },
            ],
            &json!({"tools":["x".repeat(300)]}),
        );
        assert!(p.warning && p.used > 350);
        assert_eq!(p.used, p.before);
        assert_eq!(p.messages.len(), 2);
    }
}
