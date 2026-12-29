BEGIN TRANSACTION;
FOR $op IN $transitions {
    LET $job = type::record('agent_task', $op.tid);
    LET $dialog = type::record('agent_context', $op.cid);
    LET $identity = type::record('agent', $op.owner);
    LET $target = type::record('agent', $op.executor);
    LET $prior = type::record('agent_event', $op.previous_id);
    LET $tail = IF $op.previous_kind = 'toolResult' {
        LET $message = type::record('agent_event', 'i' + $op.previous_id);
        IF $message.kind != 'message' OR $message.visibility != 'internal' OR $message.context != $dialog
            OR $message.seq != $prior.seq + 1 OR $message.data.message.toolCallId != $prior.data.toolCallId {
            THROW 'Invalid tool message';
        };
        $message
    } ELSE { $prior };
    LET $context_row = SELECT owner, initiator, last_completion_seq FROM ONLY $dialog FOR UPDATE;
    LET $previous = SELECT owner, owner_version, initiator, context, status, executor, executor_version,
        submission, request.input_event, request.forgotten_memory, revision, last_seq, last_write, started_at, finished_at FROM ONLY $job FOR UPDATE;
    LET $state = type::record('agent_execution', $op.tid);
    LET $execution = SELECT task, revision, phase, signature, pending_input, pending_approval FROM ONLY $state FOR UPDATE;
    LET $terminal = $op.status IN ['completed', 'failed', 'expired', 'rejected', 'canceled'];
    IF $execution.task != $job OR $execution.revision != $op.revision OR $execution.phase != $op.previous_status
        OR $context_row.owner != $identity OR $context_row.initiator != $op.subject
        OR $previous.owner != $identity OR $previous.owner_version.agent != $identity
        OR $previous.initiator != $op.subject OR $previous.context != $dialog
        OR ($op.assigned = false AND ($previous.executor != NONE OR $previous.executor_version != NONE
            OR $previous.submission != NONE OR $target != $identity OR $prior.agent != $identity
            OR $op.previous_status NOT IN ['created','inputRequired']
            OR $op.status NOT IN ['created','inputRequired','canceled','rejected']
            OR ($op.revision = 1 AND ($previous.request.input_event != $prior OR $op.previous_kind != 'message' OR $op.previous_seq != 2))
            OR ($op.revision > 1 AND $op.previous_kind NOT IN ['status','inputRequired','artifact'])))
        OR ($op.assigned AND ($previous.executor != $target OR $previous.executor_version.agent != $target
            OR $previous.submission != $op.position))
        OR $previous.status != $op.previous_status OR $previous.revision != $op.revision OR $previous.finished_at != NONE
        OR ($op.required_write != NONE AND $previous.last_write != $op.required_write)
        OR $previous.last_seq != $op.previous_seq
        OR $prior.task != $job OR $tail.task != $job OR $tail.seq != $op.previous_seq OR $prior.context != $dialog
        OR $prior.kind != $op.previous_kind OR $prior.timestamp != time::from_millis($op.previous_time)
        OR ($op.previous_kind = 'status' AND ($prior.data.status != $op.previous_status OR $prior.agent != $target))
        OR ($op.started = NONE AND $previous.started_at != NONE)
        OR ($op.started != NONE AND $previous.started_at != time::from_millis($op.started)) {
        THROW 'Invalid task transition';
    };
    IF $execution.signature != 'legacy' AND $op.previous_status IN ['inputRequired','approvalRequired'] {
        LET $wait = IF $op.previous_status = 'inputRequired' { $execution.pending_input } ELSE { $execution.pending_approval };
        IF $wait.event != type::record('agent_event', $op.wait_id) OR $wait.event.task != $job
            OR ($wait.event != $prior AND $prior.kind != 'artifact')
            OR $wait.event.kind != $op.previous_status OR $wait.event.seq > $op.previous_seq
            OR $wait.call_id != $wait.event.data.callId OR time::millis($wait.expires_at) != $wait.event.data.expiresAt {
            THROW 'Invalid pending request';
        };
    };
    FOR $item IN $op.ancestors {
        LET $ancestor = type::record('agent_task', $item.id);
        LET $child = type::record('agent_task', $item.child);
        LET $row = SELECT owner, initiator FROM ONLY $ancestor FOR UPDATE;
        IF $child.parent != $ancestor OR $row.owner != $identity OR $row.initiator != $op.subject {
            THROW 'Invalid task ancestor';
        };
        UPDATE $ancestor SET usage = $item.usage RETURN NONE;
        UPDATE type::record('agent_execution', $item.id) SET
            continuation = (continuation ?? { mcp: [], input_after: false }) + { elapsed_ms: $item.elapsed_ms },
            waiting_for = IF $terminal { waiting_for.filter(|$id| $id != $job) } ELSE { waiting_for },
            updated_at = time::now() WHERE task = $ancestor RETURN NONE;
    };
    IF $op.status = 'completed' {
        LET $number = $context_row.last_completion_seq + 1;
        UPDATE $dialog SET last_completion_seq = $number RETURN NONE;
        LET $plans = ($op.extractions ?? []).filter(|$plan| $plan.resource NOT IN ($previous.request.forgotten_memory ?? []));
        UPDATE $job SET result_event = type::record('agent_event', $op.result_id), completion_seq = $number,
            request.extractions = IF array::len($plans) > 0 { $plans } RETURN NONE;
    } ELSE IF $op.status IN ['failed', 'expired', 'rejected'] {
        UPDATE $job SET error_event = type::record('agent_event', $op.error_id) RETURN NONE;
    } ELSE IF $op.status = 'working' AND $previous.started_at = NONE {
        UPDATE $job SET started_at = time::from_millis($op.at),
            history_seq = $context_row.last_completion_seq RETURN NONE;
    };
    UPDATE $job SET status = $op.status, usage = $op.usage, last_seq = $op.last, revision += 1, last_write = $write_id,
        expires_at = IF $op.expires != NONE { time::from_millis($op.expires) },
        finished_at = IF $terminal { time::from_millis($op.at) } RETURN NONE;
    FOR $item IN $op.events {
        CREATE type::record('agent_event', $item.id) SET task = $job, context = $dialog,
            agent = type::record('agent', $item.agent), seq = $item.seq, kind = $item.kind,
            visibility = $item.visibility, timestamp = time::from_millis($item.at),
            data = $item.data, attachments = $item.parts RETURN NONE;
    };
    IF $op.mid != NONE {
        LET $root = type::record('agent_task', $op.root);
        LET $answer = type::record('agent_event', $op.answer);
        IF $root.owner != $identity OR $root.initiator != $op.subject OR $root.parent != NONE
            OR $answer.task != $job OR $answer.context != $dialog OR $answer.kind != 'message'
            OR $answer.visibility != 'public' OR $answer.data.message.role != 'user' {
            THROW 'Invalid A2A reply';
        };
        CREATE a2a_incoming SET owner = $identity, initiator = $op.subject, message_id = $op.mid,
            task = $root, event = $answer, output_modes = [] RETURN NONE;
    };
    IF $op.call != NONE {
        LET $call = type::record('agent_call', $op.call.id);
        IF $op.call.remaining = NONE {
            LET $grant = IF $op.call.approved { $execution.pending_approval };
            LET $data = IF $op.call.approved {
                IF $grant.event.task != $job OR $grant.event.kind != 'approvalRequired'
                    OR $grant.call_id != $op.call.id OR $grant.decision.task != $job
                    OR $grant.decision.kind != 'approvalGranted' OR $grant.decision.data.callId != $op.call.id {
                    THROW 'Invalid tool approval';
                };
                $grant.event.data
            } ELSE {
                array::last($op.events.filter(|$e| $e.kind = 'toolCall')).data
            };
            IF $data.callId != $op.call.id OR $data.name != $op.call.name OR $data.toolCallId != $op.call.tool {
                THROW 'Invalid tool dispatch';
            };
            CREATE $call SET task = $job, step = $op.usage.steps, kind = 'tool', target = $data.name,
                tool_call_id = $data.toolCallId, approval_event = $grant.decision,
                arguments = IF $data.sensitive = true { {} } ELSE { $data.arguments },
                state = 'dispatched', created_at = time::now(), updated_at = time::now() RETURN NONE;
        } ELSE {
            LET $data = array::last($op.events.filter(|$e| $e.kind = 'toolResult')).data;
            IF $call.task != $job OR $call.state != 'dispatched' OR $data.callId != $op.call.id
                OR $call.target != $data.name OR $call.tool_call_id != $data.toolCallId {
                THROW 'Invalid tool completion';
            };
            UPDATE $call SET updated_at = time::now(),
                state = IF $op.call.failure = NULL { 'completed' } ELSE { 'failed' },
                error = IF $op.call.failure != NULL { { code: $op.call.failure } },
                result = IF $op.call.failure = NULL {
                    IF $data.sensitive = true { { sensitive: true } } ELSE { { value: $data.result } }
                } RETURN NONE;
        };
    };
    IF $terminal {
        IF $job.request.uploads != NONE {
            UPDATE $job SET request.uploads = NONE RETURN NONE;
        };
        IF $op.not_sent != NONE {
            LET $unused = type::record('agent_call', $op.not_sent);
            IF $unused.task != $job OR $unused.state != 'dispatched' {
                THROW 'Invalid unsent tool call';
            };
            UPDATE $unused SET state = 'canceled', error = { code: 'TOOL_CANCELLED' },
                updated_at = time::now() RETURN NONE;
        };
        IF $op.status != 'completed' {
            UPDATE agent_call SET state = 'failed', error = { code: 'UNKNOWN_TOOL_RESULT' }, updated_at = time::now()
                WHERE task = $job AND state = 'dispatched' RETURN NONE;
        };
        IF $op.remote != NONE {
            UPDATE $job SET request.remote = $op.remote RETURN NONE;
        };
        DELETE $state RETURN NONE;
    } ELSE {
        LET $last = array::last($op.events);
        LET $question = IF $op.status = 'inputRequired' AND array::len($op.events) = 0 {
            $execution.pending_input
        } ELSE IF $op.status = 'inputRequired' {
            { event: type::record('agent_event', $last.id), call_id: $last.data.callId,
              expires_at: time::from_millis($op.expires), resume: $op.resume,
              source: IF $last.data.sourceTaskId != NONE { type::record('agent_task', $last.data.sourceTaskId) } }
        };
        LET $approval = IF $op.status = 'approvalRequired' {
            { event: type::record('agent_event', $last.id), call_id: $last.data.callId,
              expires_at: time::from_millis($op.expires), volatile: $op.volatile = true }
        } ELSE IF $op.keep_approval = true { $execution.pending_approval };
        UPDATE $state SET phase = $op.status, revision += 1, step = $op.usage.steps,
            history_until = $job.history_seq ?? 0,
            prompt_events += $op.prompt.map(|$id| type::record('agent_event', $id)),
            continuation = IF $op.call != NONE {
                $op.continuation + { call_id: $op.call.id, remaining: $op.call.remaining }
            } ELSE { $op.continuation }, pending_input = $question, pending_approval = $approval,
            deferred = $op.deferred, remote = IF $op.cancel_decision != NONE {
                $op.remote + { cancel: $op.cancel_decision }
            } ELSE { $op.remote }, updated_at = time::now() RETURN NONE;
        IF $op.previous_status = 'approvalRequired' {
            LET $decision = $op.events[0];
            IF $decision.kind NOT IN ['approvalGranted','approvalRejected','approvalExpired']
                OR ($approval != NONE AND $decision.data.callId != $approval.call_id) {
                THROW 'Invalid approval decision';
            };
            IF $approval != NONE {
                UPDATE $state SET pending_approval.decision = type::record('agent_event', $decision.id) RETURN NONE;
            };
        };
    };
};
COMMIT TRANSACTION;
