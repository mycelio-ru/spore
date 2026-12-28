BEGIN TRANSACTION;
LET $job = type::record('agent_task', $tid);
LET $previous = SELECT owner, owner_version, initiator, context, status, executor, executor_version, revision, last_seq FROM ONLY $job FOR UPDATE;
LET $state = type::record('agent_execution', $tid);
LET $execution = SELECT task, revision, phase FROM ONLY $state FOR UPDATE;
LET $identity = type::record('agent', $owner);
LET $dialog = type::record('agent_context', $cid);
LET $prior = type::record('agent_event', $previous_id);
IF $execution.task != $job OR $execution.revision != $revision OR $execution.phase != 'created'
    OR $previous.owner != $identity OR $previous.owner_version.agent != $identity
    OR $previous.initiator != $subject OR $previous.context != $dialog
    OR $dialog.owner != $identity OR $dialog.initiator != $subject
    OR $previous.status != 'created' OR $previous.executor != NONE OR $previous.executor_version != NONE
    OR $previous.revision != $revision OR $previous.last_seq != $previous_seq
    OR $prior.task != $job OR $prior.context != $dialog OR $prior.agent != $identity OR $prior.seq != $previous_seq
    OR ($revision = 1 AND ($previous_seq != 2 OR $prior.kind != 'message' OR $job.request.input_event != $prior))
    OR ($revision > 1 AND $prior.kind != 'artifact' AND ($prior.kind != 'status' OR $prior.data.status != 'created')) {
    THROW 'Invalid task submission';
};
LET $target = type::record('agent', $executor);
IF $job.request.input_question != NONE {
    LET $root_state = type::record('agent_execution', record::id($job.parent));
    LET $wait = SELECT task, pending_input FROM ONLY $root_state FOR UPDATE;
    IF $wait.task != $job.parent OR $wait.pending_input.event != $job.request.input_question
        OR ($wait.pending_input.handler != NONE AND $wait.pending_input.handler != $job)
        OR $job.parent.owner_version.settings.input_handler != $executor {
        THROW 'Invalid input handler submission';
    };
};
LET $definition = SELECT current_version, disposed_at FROM ONLY $target FOR UPDATE;
LET $number = $definition.current_version;
LET $version_ref = type::record('agent_version', [$target, $number]);
IF $definition.disposed_at != NONE OR $version_ref.agent != $target OR $version_ref.version != $number {
    THROW 'Invalid task executor';
};
UPDATE $job SET executor = $target, executor_version = $version_ref, submission = $position,
    request.direct_submission = $direct, limits = $limits, status = 'submitted', last_seq = $last, revision += 1, last_write = $write_id RETURN NONE;
FOR $item IN $events {
    CREATE type::record('agent_event', $item.id) SET task = $job, context = $dialog,
        agent = type::record('agent', $item.agent), seq = $item.seq, kind = $item.kind,
        visibility = 'public', timestamp = time::from_millis($item.at),
        data = $item.data, attachments = [] RETURN NONE;
};
UPDATE $state SET phase = 'submitted', revision += 1, signature = $signature,
    updated_at = time::now() RETURN NONE;
FOR $item IN $ancestors {
    LET $ancestor = type::record('agent_task', $item.id);
    LET $child = type::record('agent_task', $item.child);
    LET $parent_state = type::record('agent_execution', $item.id);
    IF $child.parent != $ancestor OR $ancestor.owner != $identity OR $ancestor.initiator != $subject
        OR $ancestor.finished_at != NONE OR $parent_state.task != $ancestor
        OR $parent_state.revision != $ancestor.revision OR $parent_state.phase != $ancestor.status {
        THROW 'Invalid delegation ancestor';
    };
    UPDATE $parent_state SET waiting_for += $job, updated_at = time::now() RETURN NONE;
};
COMMIT TRANSACTION;
