use super::{Agent, ContextBinding, Registry, TaskRevision, hooks, writes};
use crate::{
    access::Access,
    registry::errors::AgentError,
    registry::{
        events::{self, RegisteredTask},
        store::{Record, Registration, Scope},
    },
};
use database::{Object, Value, params::shared_bytes};
use serde_json::json;
use std::rc::Rc;

pub(super) fn attachments(event: &crate::Event) -> Vec<Value> {
    event
        .attachments
        .iter()
        .map(|(field, data)| {
            let mut part = Object::new();
            part.insert("field", field.clone());
            part.insert("data", shared_bytes(data.clone()));
            Value::Object(part)
        })
        .collect()
}

fn parameters(task: &RegisteredTask, subject: &str, implicit: bool) -> Object {
    let t = &task.task;
    let status = task.at(0).expect("initial status");
    let input = task.at(1).expect("initial message");
    let artifacts: Vec<_> = task
        .input_artifacts
        .borrow()
        .iter()
        .filter(|a| a.version.file.inline.is_none())
        .map(|a| a.version.reference())
        .collect();
    let mut params = Object::new();
    params.insert("owner", t.owner_id.clone());
    params.insert("subject", subject.to_owned());
    params.insert("cid", t.context_id.clone());
    params.insert("implicit", implicit);
    params.insert("mode", task.concurrency.as_str().to_owned());
    params.insert("tid", t.id.clone());
    if let Some(parent) = &t.parent_id {
        params.insert("pid", parent.clone());
    }
    params.insert("created", t.created_at as i64);
    params.insert("priority", t.request.priority as i64);
    params.insert("limits", json!(t.limits));
    params.insert("usage", task.usage());
    params.insert(
        "spec",
        json!({
            "metadata":t.request.metadata, "require_approval":t.request.require_approval,
            "detached":t.request.detached, "tools":t.tools, "hooks":hooks(&task.hooks),
            "artifacts":artifacts, "artifact_recipient":task.artifact_recipient.get()
        }),
    );
    params.insert("status_id", status.meta.id.clone());
    params.insert("status_data", status.data.clone());
    params.insert("input_id", input.meta.id.clone());
    params.insert("input_data", input.data.clone());
    params.insert("parts", Value::Array(attachments(&input).into()));
    params
}

impl Registry {
    pub async fn register_task(
        &self,
        owner: &str,
        agent: &Agent,
        caller: &Access,
        scope: &Scope,
        registration: &Registration,
    ) -> Result<Option<Record>, AgentError> {
        let database = self.context_database(owner, caller.initiator());
        let Some(task) = self.prepare_registration(
            owner,
            agent,
            caller,
            scope,
            registration,
            database.is_some(),
        )?
        else {
            return Ok(None);
        };
        if let Some((db, subject)) = database {
            self.persist_registration(db, subject, &task, scope, caller.is_direct(), None, None)
                .await?;
        }
        self.publish_registration(agent, caller, scope, task)
            .map(Some)
    }

    pub(in crate::registry) async fn persist_registration(
        &self,
        db: &database::Database,
        subject: String,
        task: &Rc<RegisteredTask>,
        scope: &Scope,
        direct: bool,
        question: Option<&crate::Event>,
        incoming: Option<&str>,
    ) -> Result<(), AgentError> {
        let implicit = !matches!(scope, Scope::Context(_));
        let mut params = parameters(task, &subject, implicit);
        params.insert("direct", direct);
        if let Some(mid) = incoming {
            super::incoming::registration(&mut params, task, mid);
        }
        if let Some(question) = question {
            params.insert("question", question.meta.id.clone());
            params.insert(
                "call_id",
                question.data["callId"]
                    .as_str()
                    .ok_or_else(events::invalid_state)?
                    .to_owned(),
            );
        }
        // A parent can reserve a cancellation while registration is in flight.
        task.database_registration.set(true);
        self.store
            .borrow_mut()
            .registering
            .insert(task.task.id.clone(), task.clone());
        let initial = TaskRevision {
            revision: 1,
            seq: 2,
            internal: 0,
            status: crate::Status::Created,
        };
        let expected = writes::expected(task, &subject, None, initial);
        let result = writes::commit(
            db,
            include_str!("../../../asset/persistence/task.surql"),
            params,
            vec![expected],
        )
        .await;
        let mut store = self.store.borrow_mut();
        store.registering.remove(&task.task.id);
        if !self.agents.contains_key(&task.task.owner_id) {
            store.wake.notify_one();
        }
        if task.finishing.get() {
            store.stop_ready.notify_one();
        }
        if let Err(error) = result {
            task.database_registration.set(false);
            return Err(error);
        }
        task.database_revision.set(Some(initial));
        if implicit {
            store.database_contexts.insert(
                task.task.context_id.clone(),
                ContextBinding::new(subject, true),
            );
        }

        Ok(())
    }
}

// Flush public events accumulated since the previous durable status.
fn submission(
    task: &RegisteredTask,
    subject: String,
    executor: &str,
    at: u64,
    head: TaskRevision,
) -> Object {
    let mut events = Vec::new();
    for index in head.seq..task.len() {
        let event = task.at(index).expect("registered task history");
        let meta = &event.meta;
        let data = if crate::reserved(&meta.kind) {
            event.data.clone()
        } else {
            json!({"value":event.data})
        };
        events.push(json!({"id":meta.id, "seq":index+1, "agent":meta.agent_id, "kind":meta.kind, "at":meta.timestamp, "data":data}));
    }
    let status = task.meta("status", at);
    events.push(json!({"id":status.id, "seq":task.len()+1, "agent":executor, "kind":"status", "at":at, "data":{"status":"submitted"}}));
    let mut params = Object::new();
    params.insert("tid", task.task.id.clone());
    params.insert("cid", task.task.context_id.clone());
    params.insert("owner", task.task.owner_id.clone());
    params.insert("subject", subject);
    params.insert("executor", executor.to_owned());
    params.insert("revision", head.revision as i64);
    params.insert("previous_seq", head.seq as i64);
    params.insert(
        "previous_id",
        task.at(head.seq - 1)
            .expect("checked revision")
            .meta
            .id
            .clone(),
    );
    params.insert("last", (task.len() + 1) as i64);
    params.insert("events", serde_json::Value::Array(events));
    params
}

impl Registry {
    pub(in crate::registry) fn task_subject(&self, task: &RegisteredTask) -> String {
        // A detached task can outlive the instance-to-group mapping.
        self.store
            .borrow()
            .database_contexts
            .get(&task.task.context_id)
            .map(|binding| binding.subject.clone())
            .unwrap_or_else(|| self.database_subject(&task.task.initiator))
    }

    pub(in crate::registry) async fn submit_for_worker(
        &self,
        task: &Rc<RegisteredTask>,
        target: Option<&str>,
        caller: &Access,
    ) -> Result<(), AgentError> {
        let id = &task.task.owner_id;
        let owner = self.authorized(caller, id, "run")?;
        let Some(db) = self
            .system_database
            .as_ref()
            .filter(|_| task.database_registration.get())
        else {
            return match target {
                Some(target) => self.delegate(task, &owner, target, caller),
                None => self.submit_task(id, caller, task),
            };
        };
        let delegation = target
            .map(|target| self.delegation(task, &owner, target, caller))
            .transpose()?;
        let executor = target.unwrap_or(id);
        let limits = delegation.as_ref().map_or_else(
            || task.limits(),
            |(agent, _)| task.limits().for_executor(agent.limits),
        );
        if !self
            .store
            .borrow()
            .check_admission(task, executor, limits)?
        {
            task.wait_terminal().await;
            return Ok(());
        }
        let head = TaskRevision::current(task)?;
        if head.status != crate::Status::Created
            || head.internal != 0
            || head.seq < 2
            || head.seq > task.len()
        {
            return Err(events::invalid_state());
        }
        let agent = delegation.as_ref().map_or(&owner, |(executor, _)| executor);
        let signature = super::super::recovery::Journal::signature(self, executor, agent)
            .ok_or_else(events::invalid_state)?;
        let chain = if delegation.is_some() && task.task.parent_id.is_some() {
            self.store.borrow().lineage(task)
        } else {
            Vec::new()
        };
        let ancestors: Vec<_> = chain
            .windows(2)
            .map(|pair| json!({"id":pair[0].task.id, "child":pair[1].task.id}))
            .collect();
        self.store.borrow().reserve_slot(executor, task);
        // Delegate registration and completion both update the ancestors' wait lists.
        let _usage = match chain.first() {
            Some(root) => Some(root.usage_write.get_or_init(Default::default).lock().await),
            None => None,
        };
        let at = events::now();
        let subject = self.task_subject(task);
        let next = TaskRevision {
            revision: head.revision + 1,
            seq: task.len() + 1,
            internal: 0,
            status: crate::Status::Submitted,
        };
        let expected = writes::expected(task, &subject, Some(executor), next);
        let mut params = submission(task, subject, executor, at, head);
        // The initiator alone cannot reproduce a delegated caller's narrower rights.
        params.insert("direct", caller.is_direct());
        params.insert("signature", signature);
        params.insert("ancestors", serde_json::Value::Array(ancestors));
        params.insert("position", task.submission.get() as i64);
        params.insert("limits", json!(limits));
        let written = writes::commit(
            db,
            include_str!("../../../asset/persistence/submit.surql"),
            params,
            vec![expected],
        )
        .await;
        let result = written.and_then(|_| {
            task.database_revision.set(Some(next));
            // The committed submission is the predecessor of any cancellation or rejection.
            if let Some((agent, command)) = delegation {
                self.finish_delegation(task, &agent, command, Some(at))?;
            } else {
                task.caller.get_or_init(|| caller.clone());
                self.store
                    .borrow()
                    .transition_at(task, events::Command::Submit, Some(at))?;
            }
            let allowed = self.authorized(caller, id, "run").and_then(|_| {
                let agent = self.live(executor)?;
                self.check_run(task, &agent)
            });
            if let Err(error) = &allowed {
                self.store.borrow().reject(task.clone(), error.clone());
            }
            allowed
        });
        let store = self.store.borrow();
        if task.finishing.get() {
            store.stop_ready.notify_one();
        }
        if result.is_err() && task.submitting() {
            store.release_slot(executor, task);
        }
        // A descendant can ask for input while admission is awaiting the database.
        let forwarded = store.forward_input(task, false);
        result.and(forwarded.map(|_| ()))
    }
}
