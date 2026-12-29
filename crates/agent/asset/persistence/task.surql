BEGIN TRANSACTION;
LET $identity = type::record('agent', $owner);
LET $number = $identity.current_version;
LET $version_ref = type::record('agent_version', [$identity, $number]);
IF $identity.disposed_at != NONE OR $version_ref.agent != $identity OR $version_ref.version != $number {
    THROW 'Invalid task owner';
};
LET $dialog = type::record('agent_context', $cid);
IF $implicit {
    CREATE $dialog SET owner = $identity, initiator = $subject, concurrency = $mode,
        created_at = time::now(), last_completion_seq = 0 RETURN NONE;
} ELSE IF $dialog.owner != $identity OR $dialog.initiator != $subject OR $dialog.concurrency != $mode {
    THROW 'Invalid task context';
};
LET $parent_ref = IF $pid != NONE { type::record('agent_task', $pid) } ELSE { NONE };
IF $parent_ref != NONE AND ($parent_ref.owner != $identity OR $parent_ref.initiator != $subject) {
    THROW 'Invalid task parent';
};
FOR $part IN $spec.artifacts {
    LET $version = type::record('agent_artifact_version', $part.id);
    LET $source = type::record('agent_context', $part.context);
    IF $version.file_id != $part.id OR $version.version != $part.version
        OR $version.artifact.context != $source OR $version.artifact.name != $part.name
        OR $source.owner != type::record('agent', $part.owner) OR $source.initiator != $subject {
        THROW 'Invalid input artifact';
    };
};
LET $job = type::record('agent_task', $tid);
LET $at = time::from_millis($created);
CREATE $job SET owner = $identity, owner_version = $version_ref, initiator = $subject,
    context = $dialog, parent = $parent_ref, status = 'created',
    request = $spec, request.direct_registration = $direct, request.input_event = type::record('agent_event', $input_id),
    limits = $limits, usage = $usage, priority = $priority,
    created_at = $at, last_seq = 2, revision = 1, last_write = $write_id RETURN NONE;
IF $question != NONE {
    LET $question_ref = type::record('agent_event', $question);
    LET $root_state = type::record('agent_execution', $pid);
    LET $wait = SELECT task, phase, pending_input FROM ONLY $root_state FOR UPDATE;
    IF $wait.task != $parent_ref OR $wait.phase != 'inputRequired'
        OR $wait.pending_input.event != $question_ref OR $wait.pending_input.call_id != $call_id
        OR $wait.pending_input.handler != NONE OR $parent_ref.status != 'inputRequired' OR $question_ref.task != $parent_ref
        OR $question_ref.context != $parent_ref.context OR $question_ref.kind != 'inputRequired'
        OR $question_ref.visibility != 'public' OR $question_ref.data.callId != $call_id {
        THROW 'Invalid input handler question';
    };
    UPDATE $root_state SET pending_input.handler = $job RETURN NONE;
    UPDATE $job SET request.input_question = $question_ref RETURN NONE;
};
CREATE type::record('agent_event', $status_id) SET task = $job, context = $dialog, agent = $identity,
    seq = 1, kind = 'status', visibility = 'public', timestamp = $at, data = $status_data, attachments = [] RETURN NONE;
CREATE type::record('agent_event', $input_id) SET task = $job, context = $dialog, agent = $identity,
    seq = 2, kind = 'message', visibility = 'public', timestamp = $at, data = $input_data, attachments = $parts RETURN NONE;
CREATE type::record('agent_execution', $tid) SET task = $job, revision = 1,
    phase = 'created', step = 0, history_until = 0, prompt_events = [type::record('agent_event', $input_id)],
    tools = $spec.tools, hooks = $spec.hooks.map(|$hook| $hook.binding),
    inputs = $spec.artifacts.map(|$part| type::record('agent_artifact_version', $part.id)),
    waiting_for = [], signature = $version_ref.config_hash, updated_at = $at RETURN NONE;
IF $mid != NONE {
    IF $alias != NONE {
        IF $implicit {
            CREATE a2a_context SET owner = $identity, initiator = $subject,
                client_context_id = $alias, context = $dialog RETURN NONE;
        } ELSE IF array::len(SELECT id FROM a2a_context WHERE owner = $identity AND initiator = $subject
                AND client_context_id = $alias AND context = $dialog) != 1 {
            THROW 'Invalid A2A context';
        };
    };
    UPDATE $job SET request.a2a = $mid, request.client_context = $alias, request.uploads = $uploads RETURN NONE;
    CREATE a2a_incoming SET owner = $identity, initiator = $subject, message_id = $mid,
        task = $job, event = type::record('agent_event', $input_id), output_modes = $modes,
        upload_digest = $digest RETURN NONE;
};
COMMIT TRANSACTION;
