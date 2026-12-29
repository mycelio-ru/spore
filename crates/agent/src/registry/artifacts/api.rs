//! Resolve JS artifact handles against the registry that owns the versions.
use super::{Content, File, Input, Record, Registry, Version, VersionData, error};
use crate::{access::Access, registry::errors::AgentError, registry::store::Scope};
use std::{rc::Rc, sync::Arc};

#[derive(Clone)]
pub enum Target {
    Context(String, String),
    Task(String, String),
    Version(Arc<VersionData>),
}

impl Target {
    pub fn owner(&self) -> &str {
        match self {
            Self::Context(owner, _) | Self::Task(owner, _) => owner,
            Self::Version(v) => &v.owner,
        }
    }
}

pub enum Query {
    List,
    Get(String, Option<u64>),
    Check(&'static str),
    Pin(bool),
    Open,
}

pub enum Answer {
    Versions(Vec<Arc<VersionData>>),
    Pinned(bool),
    File(Arc<File>),
}

pub enum Change {
    Publish(Input),
    Delete(Option<String>),
}

impl Change {
    pub fn permission(&self) -> &'static str {
        match self {
            Self::Publish(_) => "emit",
            Self::Delete(_) => "delete",
        }
    }
}

impl Registry {
    pub(in crate::registry) fn authorize_artifact(
        &self,
        caller: &Access,
        source: &Record,
        action: &str,
    ) -> Result<(), AgentError> {
        let allowed = match source {
            Record::Context(c) => {
                let agent = self.live(&c.owner_id)?;
                self.can_access_agent(caller, &c.owner_id, &agent, action)
                    && caller.owns(&c.initiator, &c.owner_id, action)
            }
            Record::Task(t) => t.can_access(caller, action),
        };
        allowed
            .then_some(())
            .ok_or_else(crate::registry::errors::denied)
    }

    pub fn resolve_version(
        &self,
        caller: &Access,
        data: &Arc<VersionData>,
    ) -> Result<Rc<Version>, AgentError> {
        let version = self
            .store
            .borrow()
            .artifacts
            .get(&data.context)
            .into_iter()
            .flatten()
            .find(|v| Arc::ptr_eq(&v.data, data))
            .cloned()
            .ok_or_else(|| error("ARTIFACT_DELETED"))?;
        self.authorize_artifact(caller, &version.source, "view")?;
        version.check()?;
        Ok(version)
    }

    fn source(
        &self,
        caller: &Access,
        target: &Target,
    ) -> Result<(Record, Option<Rc<Version>>), AgentError> {
        let (scope, id) = match target {
            Target::Context(_, id) => (Scope::Contexts, id),
            Target::Task(_, id) => (Scope::Tasks, id),
            Target::Version(data) => {
                let v = self.resolve_version(caller, data)?;
                return Ok((v.source.clone(), Some(v)));
            }
        };
        let source = self
            .store
            .borrow()
            .get(target.owner(), caller.initiator(), &scope, id)
            .ok_or_else(crate::registry::errors::denied)?;
        self.authorize_artifact(caller, &source, "view")?;
        Ok((source, None))
    }

    fn visible_versions(&self, caller: &Access, source: &Record) -> Vec<Rc<Version>> {
        let store = self.store.borrow();
        if let Record::Task(t) = source {
            return store.task_artifacts(t).cloned().collect();
        }
        store
            .artifacts
            .get(source.context_id())
            .into_iter()
            .flatten()
            .filter(|v| {
                v.available()
                    && match &v.source {
                        Record::Task(t) => t.can_access(caller, "view"),
                        _ => true,
                    }
            })
            .cloned()
            .collect()
    }

    // A task in the archive has no executable RegisteredTask. Resolve its context through the owner view.
    async fn stored_versions(
        &self,
        caller: &Access,
        target: &Target,
        query: &Query,
    ) -> Result<Option<Vec<Rc<Version>>>, AgentError> {
        if matches!(query, Query::Check(_)) && !matches!(target, Target::Version(_)) {
            return Ok(None);
        }
        let owner = target.owner();
        let Some((db, subject)) = self.context_database(owner, caller.initiator()) else {
            return Ok(None);
        };
        let (cid, task) = match target {
            Target::Context(_, id) => (id.clone(), None),
            Target::Version(v) => (v.context.clone(), None),
            Target::Task(_, id) => {
                let local = self
                    .store
                    .borrow()
                    .get(owner, caller.initiator(), &Scope::Tasks, id);
                let cid = if let Some(record) = local {
                    record.context_id().to_owned()
                } else {
                    use crate::registry::requests::Info;
                    let Some(Info::Task { context, .. }) = self
                        .task_index(caller, owner, &Scope::Tasks, Some(id))
                        .await?
                        .pop()
                    else {
                        return Err(crate::registry::errors::denied());
                    };
                    if self
                        .read_contexts(owner, caller.initiator(), Some(&context))
                        .await?
                        .is_empty()
                    {
                        return Err(crate::registry::errors::denied());
                    }
                    context
                };
                (cid, Some(id.as_str()))
            }
        };
        if !self.store.borrow().database_contexts.contains_key(&cid) {
            return Ok(None);
        }
        let (name, number) = match (target, query) {
            (Target::Version(v), Query::List) => (Some(v.file.name.as_str()), None),
            (Target::Version(v), _) => (Some(v.file.name.as_str()), Some(v.number as u64)),
            (_, Query::Get(n, k)) => (Some(n.as_str()), *k),
            _ => (None, None),
        };
        let agent = self.authorized(caller, owner, "view")?;
        let _lock = agent.artifacts.publication.lock().await;
        let items = self
            .read_versions(
                db,
                owner,
                &subject,
                &cid,
                crate::registry::persistence::VersionFilter {
                    task,
                    name,
                    number,
                    file: None,
                },
            )
            .await?;
        self.source(caller, &Target::Context(owner.to_owned(), cid))?;
        if let Target::Version(data) = target
            && !items.iter().any(|v| Arc::ptr_eq(data, &v.data))
        {
            return Err(error("ARTIFACT_DELETED"));
        }
        for item in &items {
            self.authorize_artifact(caller, &item.source, "view")?;
        }
        Ok(Some(items))
    }

    pub(in crate::registry) async fn query_artifacts(
        &self,
        caller: &Access,
        target: &Target,
        query: Query,
    ) -> Result<Answer, AgentError> {
        if let Some(items) = self.stored_versions(caller, target, &query).await? {
            match query {
                Query::List | Query::Get(..) => {
                    return Ok(Answer::Versions(
                        items.into_iter().map(|v| v.data.clone()).collect(),
                    ));
                }
                Query::Pin(value) => {
                    let v = items.first().ok_or_else(crate::registry::errors::denied)?;
                    self.authorize_artifact(caller, &v.source, "manage")?;
                    self.pin_version(caller, v, value).await?;
                    return Ok(Answer::Pinned(value));
                }
                _ => {}
            }
        }
        self.artifact_query(caller, target, query)
    }

    pub fn artifact_query(
        &self,
        caller: &Access,
        target: &Target,
        query: Query,
    ) -> Result<Answer, AgentError> {
        let (source, version) = self.source(caller, target)?;
        match query {
            Query::List | Query::Get(..) => {
                let collection = if let Some(v) = &version {
                    self.source(caller, &Target::Context(v.owner.clone(), v.context.clone()))?
                        .0
                } else {
                    source
                };
                let items = self
                    .visible_versions(caller, &collection)
                    .into_iter()
                    .filter(|v| match &query {
                        Query::Get(name, number) => {
                            *name == v.file.name && number.is_none_or(|n| n == v.number as u64)
                        }
                        _ => version
                            .as_ref()
                            .is_none_or(|current| current.file.name == v.file.name),
                    })
                    .map(|v| v.data.clone())
                    .collect();
                Ok(Answer::Versions(items))
            }
            Query::Check(action) => {
                if action != "view" {
                    self.authorize_artifact(caller, &source, action)?;
                }
                Ok(Answer::Pinned(version.is_some_and(|v| v.pinned.get())))
            }
            Query::Pin(value) => {
                self.authorize_artifact(caller, &source, "manage")?;
                version
                    .ok_or_else(crate::registry::errors::denied)?
                    .set_pin(self, value)?;
                Ok(Answer::Pinned(value))
            }
            Query::Open => Ok(Answer::File(
                version
                    .ok_or_else(crate::registry::errors::denied)?
                    .file
                    .clone(),
            )),
        }
    }

    pub async fn change_artifact(
        &self,
        caller: &Access,
        target: &Target,
        change: Change,
    ) -> Result<Option<Arc<VersionData>>, AgentError> {
        let selected = match (&change, target) {
            (Change::Delete(Some(name)), _) => {
                self.stored_versions(caller, target, &Query::Get(name.clone(), None))
                    .await?
            }
            (Change::Delete(None), Target::Context(..)) => {
                self.stored_versions(caller, target, &Query::List).await?
            }
            (_, Target::Version(_)) => {
                self.stored_versions(caller, target, &Query::Check(change.permission()))
                    .await?
            }
            _ => None,
        };
        let (source, version) = self.source(caller, target)?;
        self.authorize_artifact(caller, &source, change.permission())?;
        match change {
            Change::Publish(input) => {
                if let Content::File(id, ..) = &input.content
                    && !caller.enforce("volume", id, "read")
                {
                    return Err(crate::registry::errors::denied());
                }
                if version.is_some_and(|v| v.task_id.is_some())
                    && matches!(source, Record::Context(_))
                {
                    return Err(error("TASK_CLOSED"));
                }
                let mut versions = self.publish_artifacts(source, vec![input]).await?;
                Ok(Some(versions.pop().expect("one artifact").data.clone()))
            }
            Change::Delete(name) => {
                let items = match version {
                    Some(v) => vec![v],
                    None if matches!(source, Record::Context(_)) => selected
                        .unwrap_or_else(|| self.visible_versions(caller, &source))
                        .into_iter()
                        .filter(|v| name.as_ref().is_none_or(|n| n == &v.file.name))
                        .collect(),
                    None => return Err(crate::registry::errors::denied()),
                };
                for v in &items {
                    self.authorize_artifact(caller, &v.source, "delete")?;
                }
                self.remove_artifacts(items).await?;
                Ok(None)
            }
        }
    }
}
