BEGIN TRANSACTION;
LET $dialog = type::record('agent_context', $cid);
LET $identity = type::record('agent', $owner);
LET $context_row = SELECT owner, initiator FROM ONLY $dialog FOR UPDATE;
IF $context_row.owner != $identity OR $context_row.initiator != $subject {
    THROW 'Invalid artifact context';
};
LET $job = IF $op != NONE { type::record('agent_task', $op.tid) };
IF $op != NONE {
    LET $state = type::record('agent_execution', $op.tid);
    LET $previous = SELECT owner, initiator, context, status, revision, last_seq, finished_at FROM ONLY $job FOR UPDATE;
    LET $execution = SELECT task, revision, phase FROM ONLY $state FOR UPDATE;
    LET $prior = type::record('agent_event', $op.previous_id);
    LET $tail = IF $op.previous_kind = 'toolResult' {
        LET $message = type::record('agent_event', 'i' + $op.previous_id);
        IF $message.kind != 'message' OR $message.visibility != 'internal' OR $message.context != $dialog
            OR $message.seq != $prior.seq + 1 OR $message.data.message.toolCallId != $prior.data.toolCallId {
            THROW 'Invalid tool message';
        };
        $message
    } ELSE { $prior };
    IF $previous.owner != $identity OR $previous.initiator != $subject OR $previous.context != $dialog
        OR $previous.finished_at != NONE OR $previous.status != $op.status OR $previous.revision != $op.revision
        OR $previous.last_seq != $op.previous_seq OR $prior.task != $job OR $tail.task != $job OR $tail.seq != $op.previous_seq
        OR $execution.task != $job OR $execution.revision != $op.revision OR $execution.phase != $op.status {
        THROW 'Invalid artifact task';
    };
    -- Keep pending questions, their deadlines and approval decisions intact.
    FOR $item IN $op.events {
        CREATE type::record('agent_event', $item.id) SET task = $job, context = $dialog,
            agent = type::record('agent', $item.agent), seq = $item.seq, kind = $item.kind,
            visibility = $item.visibility, timestamp = time::from_millis($item.at),
            data = $item.data, attachments = $item.parts RETURN NONE;
    };
    UPDATE $job SET last_seq = $op.last, revision += 1, last_write = $write_id, usage = $op.usage RETURN NONE;
    UPDATE $state SET revision += 1, step = $op.usage.steps, updated_at = time::now(),
        prompt_events += $op.prompt.map(|$id| type::record('agent_event', $id)),
        continuation = IF $op.started != NONE { $op.continuation } ELSE { continuation } RETURN NONE;
    IF $remote_reply != NONE {
        UPDATE $state SET remote = $op.remote, deferred = $remote_reply RETURN NONE;
    };
    FOR $item IN $op.ancestors {
        LET $ancestor = type::record('agent_task', $item.id);
        IF type::record('agent_task', $item.child).parent != $ancestor
            OR $ancestor.owner != $identity OR $ancestor.initiator != $subject {
            THROW 'Invalid artifact ancestor';
        };
        UPDATE $ancestor SET usage = $item.usage RETURN NONE;
    };
};
FOR $part IN $versions {
    IF $pin != NONE {
        LET $version = type::record('agent_artifact_version',$part.id);
        LET $saved = SELECT * FROM ONLY $version FOR UPDATE;
        IF $saved.artifact != type::record('agent_artifact',[$dialog,$part.name])
            OR $saved.version != $part.number OR $saved.file_id != $part.id
            OR $saved.checksum != $part.checksum OR $saved.content_ref != $part.location
            OR $saved.pinned = $pin OR ($op != NONE AND $saved.task != $job)
            OR ($saved.task != NONE AND record::exists($saved.task) AND
                ($saved.task.context != $dialog OR $saved.task.initiator != $subject OR $saved.task.owner != $identity)) {
            THROW 'Invalid artifact pin';
        };
        UPDATE $version SET pinned = $pin RETURN NONE;
    } ELSE {
        IF $part.location.volume != '' {
            LET $intent = type::record('agent_artifact_pending', $part.id);
            LET $saved = SELECT * FROM ONLY $intent FOR UPDATE;
            IF $saved.phase != 'writing' OR $saved.owner != $identity OR $saved.path != $part.location.path
                OR $saved.volume != $part.location.volume OR $saved.size != $part.size OR $saved.checksum != $part.checksum {
                THROW 'Invalid artifact publication';
            };
            IF $catalog {
                UPDATE $intent SET phase = 'published' RETURN NONE;
            } ELSE {
                DELETE $intent RETURN NONE;
            };
        };
        LET $counter = type::record('agent_artifact', [$dialog, $part.name]);
        IF $part.number = 0 {
            CREATE $counter SET context = $dialog, name = $part.name, last_version = 0 RETURN NONE;
        } ELSE {
            LET $prior = SELECT context, name, last_version FROM ONLY $counter FOR UPDATE;
            IF $prior.context != $dialog OR $prior.name != $part.name OR $prior.last_version != $part.number - 1 {
                THROW 'Invalid artifact version';
            };
            UPDATE $counter SET last_version = $part.number RETURN NONE;
        };
        CREATE type::record('agent_artifact_version', $part.id) SET artifact = $counter, task = $job,
            version = $part.number, file_id = $part.id, mime_type = $part.mime, size = $part.size,
            checksum = $part.checksum, metadata = $part.metadata, content_ref = $part.location,
            pinned = false, created_at = time::from_millis($part.at), sequence = $part.sequence RETURN NONE;
    };
};
COMMIT TRANSACTION;
