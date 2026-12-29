use super::{Entry, Queued, queries};
use crate::registry::persistence::transition::tool_message;
use crate::{
    Event, Status,
    limits::{Budget, Tokens},
};
use inference::llm::Message;
use std::{sync::Arc, time::Duration};

#[derive(Default)]
pub(super) struct Turn {
    pub events: Vec<Arc<Event>>,
    pub budget: Budget,
    pub dialogue: Vec<Arc<Message>>,
    pub working: Vec<Arc<Message>>,
    pub latest_input: Option<usize>,
    pub interrupted: Option<serde_json::Value>,
}

#[derive(Default)]
struct Batch {
    request: Option<String>,
    final_usage: bool,
    index: usize,
    pending: usize,
    active: Option<String>,
    approval: Option<String>,
    decision: Option<String>,
}

impl Batch {
    fn call<'a>(&self, turn: &'a Turn) -> Option<&'a inference::llm::ToolCall> {
        let Message::Calls { calls, .. } = turn.working.get(self.index)?.as_ref() else {
            return None;
        };
        calls.get(calls.len().checked_sub(self.pending)?)
    }

    fn apply(
        &mut self,
        turn: &mut Turn,
        event: &Event,
        companion: Option<Arc<Event>>,
    ) -> Option<()> {
        let meta = &event.meta;
        let data = &event.data;
        match meta.kind.as_str() {
            "modelStart" => {
                if self.final_usage || self.pending != 0 || self.request.is_some() {
                    return None;
                }
                self.request = Some(data["requestId"].as_str()?.to_owned());
            }
            "usage" => {
                if self.request.take()? != data["requestId"].as_str()? {
                    return None;
                }
                turn.budget.steps += 1;
                turn.budget.own.add(Tokens::reported(data));
                let Some(row) = companion else {
                    self.final_usage = true;
                    return Some(());
                };
                let msg = &row.data["message"];
                if msg["role"] != "assistant" || row.data["requestId"] != data["requestId"] {
                    return None;
                }
                let calls: Vec<inference::llm::ToolCall> =
                    serde_json::from_value(msg["toolCalls"].clone()).ok()?;
                if calls.is_empty() {
                    return None;
                }
                self.index = turn.working.len();
                self.pending = calls.len();
                turn.working.push(Arc::new(Message::Calls {
                    content: serde_json::from_value(msg["content"].clone()).ok()?,
                    calls,
                }));
            }
            "toolCall" => {
                let call = self.call(turn)?;
                if self.active.is_some()
                    || data["toolCallId"] != call.id
                    || data["name"] != call.name
                    || data["arguments"].as_object()? != &call.arguments
                {
                    return None;
                }
                self.active = Some(data["callId"].as_str()?.to_owned());
                turn.budget.tool_calls += 1;
            }
            "approvalRequired" | "inputRequired" => {
                if self.active.as_deref()? != data["callId"].as_str()?
                    || data["toolCallId"] != self.call(turn)?.id
                {
                    return None;
                }
                self.approval = (meta.kind == "approvalRequired").then(|| meta.id.clone());
                self.decision = None;
            }
            "approvalGranted" | "approvalRejected" | "approvalExpired" => {
                if self.approval.is_none() || self.active.as_deref()? != data["callId"].as_str()? {
                    return None;
                }
                self.decision = Some(meta.id.clone());
            }
            "toolResult" => {
                let row = companion?;
                if self.active.take()? != data["callId"].as_str()?
                    || row.data != tool_message(data)
                    || data["toolCallId"] != self.call(turn)?.id
                {
                    return None;
                }
                turn.working.push(Arc::new(Message::Tool {
                    id: data["toolCallId"].as_str()?.to_owned(),
                    content: row.data["message"]["content"].as_str()?.to_owned(),
                }));
                self.pending = self.pending.checked_sub(1)?;
                self.approval = None;
                self.decision = None;
            }
            _ => {}
        }
        Some(())
    }
}

impl Queued {
    // Only the saved prefix can be replayed. Never infer a missing call or result.
    pub(super) fn replay(&self, entry: &Entry, rows: Vec<(bool, Arc<Event>)>) -> Option<Turn> {
        if rows.len() != self.last_seq {
            return None;
        }
        let mut turn = Turn::default();
        if let Some(c) = &self.continuation {
            turn.budget = Budget::restored(Duration::from_millis(c.elapsed_ms));
        }
        let mut links = self.prompt_events.iter();
        let mut batch = Batch::default();
        let mut started = None;
        let mut sent = false;
        let mut waiting_remote = false;
        let mut rows = rows.into_iter().peekable();
        while let Some((private, event)) = rows.next() {
            let meta = &event.meta;
            let data = &event.data;
            let pos = turn.events.len() + 1;
            if private
                || meta.id != format!("e{}-{pos}", entry.tid)
                || meta.context_id != entry.cid
                || meta.task_id != entry.tid
                || (meta.agent_id != entry.owner && meta.agent_id != self.executor)
                || (pos <= 2 && (meta.timestamp != self.created || meta.agent_id != entry.owner))
                || (pos == 1 && (meta.kind != "status" || data["status"] != "created"))
                || (pos == 2 && meta.kind != "message")
            {
                return None;
            }
            let companion = if let Some((_, row)) = rows.next_if(|(private, _)| *private) {
                if row.meta.id != format!("i{}", meta.id)
                    || row.meta.task_id != entry.tid
                    || row.meta.context_id != entry.cid
                    || row.meta.agent_id != meta.agent_id
                    || row.meta.timestamp != meta.timestamp
                {
                    return None;
                }
                match (meta.kind.as_str(), row.meta.kind.as_str()) {
                    ("usage" | "toolResult", "message")
                        if links.next()? == &row.meta.id
                            && row.data["message"]["sensitive"] != true =>
                    {
                        Some(row)
                    }
                    ("contextCompacted", "contextCompacted")
                        if row.data["strategy"] == "truncate" =>
                    {
                        None
                    }
                    _ => return None,
                }
            } else {
                None
            };
            match meta.kind.as_str() {
                "message" => {
                    if data["message"]["role"] != "user" {
                        return None;
                    }
                    let message =
                        queries::decode_message(&data["message"], event.attachments.clone())
                            .ok()?;
                    if pos == 2 || self.remote.is_some() {
                        if pos != 2 && !waiting_remote {
                            return None;
                        }
                        waiting_remote = false;
                        if links.next()? != &meta.id {
                            return None;
                        }
                    } else {
                        // The answer is a dialogue turn, but its tool result is the working message.
                        if batch.active.is_none()
                            || batch.call(&turn)?.name != crate::tools::REQUEST_INPUT
                            || rows.peek()?.1.meta.kind != "toolResult"
                        {
                            return None;
                        }
                        turn.latest_input = Some(turn.working.len());
                    }
                    turn.dialogue.push(message);
                }
                "status" if data["status"] == "working" => {
                    started.get_or_insert(meta.timestamp);
                }
                "inputRequired"
                    if data["sourceTaskId"].is_string() && entry.parent_id.is_none() => {}
                "a2aSend" => {
                    if self.remote.is_none()
                        || started.is_none()
                        || sent
                        || waiting_remote
                        || data["agentId"] != self.executor
                        || !super::valid_id(data["messageId"].as_str()?)
                    {
                        return None;
                    }
                    sent = true;
                    turn.budget.steps += 1;
                }
                "a2aStatus" => {
                    let remote = self.remote.as_ref()?;
                    if !sent
                        || data["remoteId"] != remote.id.as_deref()?
                        || data["remoteContextId"] != remote.context.as_deref()?
                    {
                        return None;
                    }
                }
                "inputRequired" if self.remote.is_some() => {
                    if !sent
                        || self.remote.as_ref()?.question.is_none()
                        || data["toolCallId"].is_string()
                    {
                        return None;
                    }
                    sent = false;
                    waiting_remote = true;
                }
                "modelStart" if started.is_none() || self.remote.is_some() => return None,
                _ => batch.apply(&mut turn, &event, companion)?,
            }
            turn.events.push(event);
        }
        let last = turn
            .events
            .iter()
            .rev()
            .find(|e| e.meta.kind != "artifact" && crate::reserved(&e.meta.kind))?;
        let local = self.resume.unwrap_or(self.status);
        let saved = self.continuation.as_ref();
        let marker = saved.and_then(|c| c.call_id.as_deref());
        if let Some(remote) = &self.remote {
            if turn.budget.steps == 0
                || !self.calls.is_empty()
                || marker.is_some()
                || waiting_remote != (local == Status::InputRequired)
                || (self.deferred.is_none() && sent != remote.observe)
                || (local == Status::Working && !remote.observe && self.deferred.is_none())
                || (remote.observe && local != Status::Working && local != Status::Paused)
                || (remote.id.is_none() && turn.budget.steps != 1)
            {
                return None;
            }
        } else if local == Status::Working && !batch.final_usage {
            let [call] = self.calls.as_slice() else {
                return None;
            };
            if self.status != Status::Working || call.step != u64::from(turn.budget.steps) {
                return None;
            }
            let event = turn
                .events
                .iter()
                .rev()
                .find(|e| e.meta.kind == "toolCall")?;
            if event.data["callId"] != call.cid
                || event.data["name"] != call.target
                || event.data["toolCallId"] != call.tool_call_id
            {
                return None;
            }
            match call.state.as_str() {
                "dispatched"
                    if batch.active.as_ref() == Some(&call.cid)
                        && batch.decision == call.decision
                        && saved?.remaining.is_none()
                        && marker.is_none_or(|id| id == call.cid) =>
                {
                    let mut data = event.data.clone();
                    data.as_object_mut()?.remove("arguments");
                    turn.interrupted = Some(data);
                    // The dispatch consumed any grant. No pending call is eligible to run.
                    batch.active = None;
                    batch.approval = None;
                    batch.decision = None;
                    batch.pending = 0;
                }
                "completed" | "failed"
                    if marker == Some(call.cid.as_str())
                        && saved?.remaining.is_some()
                        && last.meta.kind == "toolResult"
                        && last.data["callId"] == call.cid => {}
                _ => return None,
            }
        } else if !self.calls.is_empty() || marker.is_some() {
            return None;
        }
        if (self.remote.is_none() && batch.final_usage != self.deferred.is_some())
            || self.deferred.as_ref().is_some_and(|reply| {
                !matches!(local, Status::Working | Status::Paused)
                    || crate::final_reply(reply.clone(), String::new()).is_none()
            })
        {
            return None;
        }
        let waiting = matches!(
            self.status,
            Status::InputRequired | Status::ApprovalRequired
        );
        let tool_input = local == Status::InputRequired && self.remote.is_none();
        let remaining = self
            .continuation
            .as_ref()
            .and_then(|c| c.remaining)
            .unwrap_or(0)
            .checked_add(usize::from(tool_input))?;
        let initial = self.status == Status::Created && last.meta.id == turn.events.get(1)?.meta.id;
        if turn.events.len() < 2
            || turn.dialogue.is_empty()
            || links.next().is_some()
            || last.meta.agent_id != self.executor
            || started != self.started
            || batch.request.is_some()
            || (self.status == Status::InputRequired
                && self.question.as_ref() != Some(&last.meta.id))
            || batch.approval != self.approval
            || batch.decision != self.decision
            || batch.active.is_some() != (tool_input || batch.approval.is_some())
            || batch.pending != remaining
            || (waiting
                && (last.meta.kind != self.status.as_str()
                    || last.data["expiresAt"].as_u64() != self.expires))
            || (!waiting
                && !initial
                && self.status != Status::Working
                && (last.meta.kind != "status" || last.data["status"] != self.status.as_str()))
        {
            return None;
        }
        // Completed children are absent from the queue but still count against every ancestor.
        turn.budget.tree = serde_json::from_value(self.usage["tree"].clone()).ok()?;
        Some(turn)
    }
}
