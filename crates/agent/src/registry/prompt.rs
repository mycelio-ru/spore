use super::{
    Registry,
    events::invalid_state,
    limits::Step,
    store::{Record, Scope, Store},
};
use crate::window::Entry;
use crate::{registry::errors::AgentError, tools::Selection};
use inference::llm::Message;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Prompt {
    pub(super) history: Vec<Arc<Message>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) history_until: Option<u64>,
    dialogue: Vec<Arc<Message>>,
    #[serde(skip)]
    completed: Option<u64>,
    working: Vec<Arc<Message>>,
    // Pending database rows, keyed by the public event they follow.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(super) internal: std::collections::BTreeMap<usize, Arc<Value>>,
    #[serde(skip)]
    question_id: Option<String>,
    #[serde(skip)]
    pub approval: Option<(
        std::rc::Rc<super::events::Approval>,
        crate::tools::Interception,
    )>,
    #[serde(skip)]
    pub pending: Option<std::vec::IntoIter<inference::llm::ToolCall>>,
    #[serde(skip)]
    pub(super) recalled: std::collections::BTreeMap<String, Vec<crate::memory::Pick>>,
    #[serde(skip)]
    pub(super) memory_reads: std::collections::BTreeSet<String>,
    latest_input: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) mcp: Vec<String>,
}

impl Prompt {
    pub(super) fn checkpoint(&self) -> Self {
        Self {
            history: self.history.clone(),
            history_until: self.history_until,
            dialogue: self.dialogue.clone(),
            working: self.working.clone(),
            internal: self.internal.clone(),
            latest_input: self.latest_input,
            mcp: self.mcp.clone(),
            ..Default::default()
        }
    }

    pub(super) fn can_resume(&self, call: &Value) -> bool {
        !self.dialogue.is_empty()
            && matches!(self.working.last().map(Arc::as_ref), Some(Message::Tool { id, .. }) if call["toolCallId"] == *id)
    }

    pub(super) fn restore_pending(
        &mut self,
        remaining: usize,
        question: Option<&Value>,
    ) -> crate::Result<()> {
        let index = self
            .working
            .iter()
            .rposition(|m| matches!(m.as_ref(), Message::Calls { .. }))
            .ok_or(crate::Error::ModelCalls)?;
        let Message::Calls { calls, .. } = self.working[index].as_ref() else {
            unreachable!()
        };
        let results = &self.working[index + 1..];
        if !(results.len() <= calls.len()
            && results
                .iter()
                .zip(calls)
                .all(|(m, c)| matches!(m.as_ref(), Message::Tool {id,..} if id == &c.id)))
        {
            return Err(crate::Error::ToolResults);
        };
        let mut tail = &calls[results.len()..];
        if let Some(data) = question {
            let call = tail.first().ok_or(crate::Error::InputCall)?;
            if !(call.name == crate::tools::REQUEST_INPUT && data["toolCallId"] == call.id) {
                return Err(crate::Error::InvalidCall);
            }
            tail = &tail[1..];
        }
        if tail.len() != remaining {
            return Err(crate::Error::PendingCount);
        }
        self.pending = Some(tail.to_vec().into_iter());
        if let Some(data) = question {
            self.question_id = self.check_question(data)?;
        }
        Ok(())
    }

    pub fn start(&mut self, store: &Store, record: &super::events::RegisteredTask) {
        let task = &record.task;
        self.dialogue.push(task.request.message.clone());
        if record.database_registration.get() || record.executor_id() != task.owner_id {
            return;
        }
        let records = store.find(
            &task.owner_id,
            &task.initiator,
            &Scope::Context(task.context_id.clone()),
        );
        let mut turns: Vec<_> = records
            .into_iter()
            .filter_map(|record| {
                let Record::Task(other) = record else {
                    return None;
                };
                if other.task.id == task.id {
                    return None;
                }
                let order = other.prompt.borrow().completed?;
                Some((order, other))
            })
            .collect();
        turns.sort_unstable_by_key(|(order, _)| *order);
        for (_, turn) in turns {
            self.history
                .extend(turn.prompt.borrow().dialogue.iter().cloned());
        }
    }

    pub(super) fn latest(&self) -> &Message {
        self.dialogue
            .last()
            .expect("started task has a user message")
    }

    pub(super) fn replies(&self) -> Vec<Arc<Message>> {
        self.dialogue.iter().skip(1).cloned().collect()
    }

    pub(super) fn restore_working(
        &mut self,
        working: Vec<Arc<Message>>,
        dialogue: Vec<Arc<Message>>,
        latest_input: Option<usize>,
    ) {
        self.working = working;
        self.dialogue = dialogue;
        self.latest_input = latest_input;
    }

    pub(super) fn restore_completed(
        &mut self,
        input: Arc<Message>,
        replies: Vec<Arc<Message>>,
        content: &str,
    ) {
        self.dialogue.push(input);
        self.dialogue.extend(replies);
        self.complete(content);
    }

    pub fn complete(&mut self, content: &str) {
        self.recalled.clear();
        self.memory_reads.clear();
        // Millisecond timestamps can tie when parallel turns finish together.
        static ORDER: AtomicU64 = AtomicU64::new(0);
        self.completed = Some(ORDER.fetch_add(1, Ordering::Relaxed));
        self.dialogue.push(Arc::new(Message::Text {
            role: "assistant".into(),
            content: content.into(),
        }));
        self.history = Vec::new();
        self.working = Vec::new();
        self.mcp = Vec::new();
    }

    pub(super) fn check_question(&self, data: &Value) -> Result<Option<String>, AgentError> {
        if let Some(id) = data.get("toolCallId") {
            let id = id.as_str().ok_or_else(invalid_state)?;
            let mut pending = self.working.iter().rev().map(Arc::as_ref);
            let valid = pending.find_map(|m| match m {
                Message::Calls { calls, .. } => Some(
                    calls
                        .iter()
                        .any(|c| c.name == crate::tools::REQUEST_INPUT && c.id == id),
                ),
                Message::Tool { id: seen, .. } if seen == id => Some(false),
                _ => None,
            });
            if valid != Some(true) {
                return Err(invalid_state());
            }
            return Ok(Some(id.into()));
        }
        Ok(None)
    }

    pub(super) fn set_question(&mut self, id: Option<String>) {
        self.question_id = id;
    }

    pub(super) fn answer_text(&self, message: &Message) -> Result<Option<String>, AgentError> {
        if self.question_id.is_some() {
            let content = match message {
                Message::Text { content, .. } => content.clone(),
                Message::UserParts(parts) => {
                    let mut text = String::new();
                    for part in parts {
                        let inference::llm::Part::Text(s) = part else {
                            return Err(invalid_state());
                        };
                        text.push_str(s);
                    }
                    text
                }
                _ => return Err(invalid_state()),
            };
            Ok(Some(content))
        } else {
            Ok(None)
        }
    }

    pub(super) fn answer(&mut self, message: Message, answer: Option<String>) {
        self.recalled.clear();
        let message = Arc::new(message);
        let reply = match (self.question_id.take(), answer) {
            (Some(id), Some(content)) => Arc::new(Message::Tool { id, content }),
            _ => message.clone(),
        };
        self.dialogue.push(message);
        self.latest_input = Some(self.working.len());
        self.working.push(reply);
    }

    fn entries(&self, instruction: &str) -> Vec<Entry> {
        let mut entries = Vec::new();
        if !instruction.is_empty() {
            entries.push(Entry {
                message: Message::Text {
                    role: "system".into(),
                    content: instruction.into(),
                },
                pinned: true,
            });
        }
        entries.extend(self.history.iter().map(|m| Entry {
            message: (**m).clone(),
            pinned: false,
        }));
        entries.push(Entry {
            message: (*self.dialogue[0]).clone(),
            pinned: true,
        });
        let latest = self
            .working
            .iter()
            .rposition(|m| matches!(m.as_ref(), Message::Calls { .. }));
        entries.extend(self.working.iter().enumerate().map(|(i, m)| Entry {
            message: (**m).clone(),
            pinned: Some(i) == latest || Some(i) == self.latest_input,
        }));
        entries
    }
}

impl Step {
    pub(super) async fn prepare_tools(
        &self,
        host: &impl super::host::Host,
        tools: &crate::tools::Registry,
        selection: &Selection,
    ) -> Result<(), AgentError> {
        let caller = crate::execution::ExecutionContext::current();
        let mut mcp = Vec::new();
        for (id, schema) in
            selection.definitions_for(&caller.access, tools, Some(self.active()?.as_ref()))
        {
            if schema.is_none() {
                host.resolve_tool(id).await?;
            }
            if let Some(signature) = tools.get(id).and_then(|tool| tool.mcp_signature()) {
                mcp.push(signature);
            }
        }
        let mut prompt = self.active()?.prompt.borrow_mut();
        if prompt.mcp.is_empty() && prompt.working.is_empty() {
            prompt.mcp.extend(mcp.into_iter().map(str::to_owned));
        } else if prompt.mcp != mcp {
            return Err(super::lifecycle::error("RECOVERY_FAILED"));
        }
        Ok(())
    }

    pub fn append_tool_message(&self, message: Message) -> Result<(), AgentError> {
        let task = self.active()?;
        if !matches!(message, Message::Calls { .. } | Message::Tool { .. }) {
            return Err(invalid_state());
        }
        task.prompt.borrow_mut().working.push(Arc::new(message));
        Ok(())
    }

    pub fn prompt(
        &self,
        registry: &Registry,
        format: Option<Value>,
    ) -> Result<(Vec<Message>, Value), AgentError> {
        let (window, entries, options) = self.prompt_parts(registry, format)?;
        self.prepare_request(&registry.store.borrow(), window, entries, options)
    }

    pub(super) fn tool_result_limit(
        &self,
        registry: &Registry,
        id: &str,
        pending: &[inference::llm::ToolCall],
    ) -> Result<usize, AgentError> {
        let task = self.active()?;
        let format = task
            .is_input_job
            .get()
            .then(|| json!({"type":"json_object"}));
        let (window, entries, options) = self.prompt_parts(registry, format)?;
        Ok(window
            .tool_result_bytes(entries, &options, id, pending)
            .min(task.limits().max_tool_result_bytes as usize))
    }

    fn prompt_parts(
        &self,
        registry: &Registry,
        format: Option<Value>,
    ) -> Result<(crate::window::Window, Vec<Entry>, Value), AgentError> {
        let task = self.active()?;
        let agent = registry.live(task.executor_id())?;
        let execution = task.execution.borrow();
        let caller = &execution.as_ref().ok_or_else(invalid_state)?.access;
        let Selection::Agent { executor, .. } = &agent.tools else {
            return Err(invalid_state());
        };
        if caller.initiator() != task.task.initiator
            || !task.caller.get().unwrap_or(caller).agent_action(
                &agent.authority,
                task.executor_id(),
                "run",
            )
            || !executor.enforce("model", &agent.model, "run")
        {
            return Err(crate::registry::errors::denied());
        }
        let tools: Vec<_> = agent
            .tools
            .definitions_for(caller, &registry.tools, Some(task.as_ref()))
            .into_iter()
            .filter_map(|(id, schema)| {
                let Some(mut definition) = schema.cloned() else {
                    return Some(Err(invalid_state()));
                };
                if crate::tools::memory::ALL.contains(&id) {
                    let allowed: Vec<_> = self
                        .knowledge
                        .resources
                        .iter()
                        .filter(|(name, view)| crate::tools::memory::permits(view, name, id))
                        .map(|(name, _)| name)
                        .collect();
                    if allowed.is_empty() {
                        return None;
                    }
                    definition["inputSchema"]["properties"]["memory"]["enum"] = json!(allowed);
                }
                Some(Ok(definition))
            })
            .collect::<Result<_, _>>()?;
        let mut options = json!({});
        if !tools.is_empty() {
            options["tools"] = Value::Array(tools);
        }
        if let Some(format) = format {
            options["responseFormat"] = format;
        }
        let entries = task.prompt.borrow().entries(&agent.instruction);
        Ok((agent.window, entries, options))
    }
}
