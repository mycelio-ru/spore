-- Keep earlier tasks in the index even when we cannot resume them yet.
SELECT record::id(id) AS tid, record::id(context) AS cid, context.concurrency AS mode,
    submission ?? 0 AS submission, record::id(owner) AS owner, initiator AS subject,
    IF parent != NONE { record::id(parent) } AS parent_id,
    -- Only a legacy row, remote operation or an in-flight turn can need journal-only data.
    IF state.remote = NONE AND (state.signature = 'legacy' OR executor.kind = 'remote' OR (status = 'working' AND state.deferred = NONE))
        AND state.continuation.call_id = NONE
        AND array::len(SELECT id FROM agent_call WHERE task = $parent.id AND state = 'dispatched' LIMIT 1) = 0
        AND state.task = id AND state.phase = status AND state.revision = revision
        AND context.owner = owner AND context.initiator = initiator AND owner_version.agent = owner
        AND owner_version.config_hash = type::record('agent_version', [owner, owner.current_version]).config_hash
        AND (executor = NONE OR (executor_version.agent = executor AND executor_version.config_hash =
            type::record('agent_version', [executor, executor.current_version]).config_hash))
        AND (state.signature = 'legacy' OR request.direct_submission = true)
        AND parent = NONE AND array::len(state.waiting_for) = 0
        AND (submission = NONE OR context.concurrency = 'parallel' OR array::len(SELECT id FROM agent_task
            WHERE context = $parent.context AND finished_at = NONE AND submission < $parent.submission
                AND submission != NONE LIMIT 1) = 0)
        AND array::len(SELECT id FROM agent_task WHERE parent = $parent.id AND finished_at = NONE LIMIT 1) = 0 {
        { owner: record::id(owner), subject: initiator, context: record::id(context), mode: context.concurrency,
          submission: submission ?? 0, revision: revision, last_seq: last_seq, status: status, signature: state.signature,
          executor: IF executor != NONE { record::id(executor) } }
    } AS journal,
    IF (request.input_question = NONE OR (parent != NONE AND parent.parent = NONE
            AND parent.status = 'inputRequired' AND (parent.owner_version.settings.input_handler ?? '') != ''
            AND request.input_question = type::record('agent_execution', record::id(parent)).pending_input.event
            AND status != 'inputRequired' AND request.direct_registration = false))
        AND context.owner = owner AND context.initiator = initiator
        AND owner.kind IN ['configured', 'temporary', 'remote'] AND owner_version.agent = owner
        AND ((owner.kind = 'temporary' AND owner.parent = NONE AND record::id(owner) = $builder)
            OR owner_version.config_hash = type::record('agent_version', [owner, owner.current_version]).config_hash)
        AND ((executor = NONE AND executor_version = NONE AND submission = NONE AND started_at = NONE
                AND (request.direct_registration = true OR request.input_question != NONE)
                AND state.signature = owner_version.config_hash
                AND (status = 'created' OR (status = 'inputRequired' AND state.pending_input.resume = 'created')))
            OR (executor.kind IN ['configured', 'temporary', 'remote'] AND executor_version.agent = executor
                AND ((executor = owner AND executor_version = owner_version AND record::id(executor) = $builder)
                    OR executor_version.config_hash = type::record('agent_version', [executor, executor.current_version]).config_hash)
                AND request.direct_submission = true AND submission > 0
                AND status IN ['submitted', 'paused', 'inputRequired', 'approvalRequired', 'working']))
        AND state.task = id AND state.phase = status AND state.revision = revision
        AND state.inputs = request.artifacts.map(|$v| type::record('agent_artifact_version', $v.id))
        AND state.inputs.all(|$v| $v.file_id = record::id($v) AND $v.artifact.context.initiator = initiator
            AND ($v.task = NONE OR !record::exists($v.task) OR ($v.task.context = $v.artifact.context AND $v.task.initiator = initiator
                AND $v.task.owner = $v.artifact.context.owner))
            AND $v.artifact.last_version >= $v.version AND $v.content_ref.volume != '')
        AND request.artifacts = state.inputs.map(|$v| {
            RETURN { owner: record::id($v.artifact.context.owner), context: record::id($v.artifact.context),
                name: $v.artifact.name, version: $v.version, id: $v.file_id };
        })
        AND state.step = usage.steps AND state.history_until = (history_seq ?? 0)
        AND ((started_at = NONE AND history_seq = NONE AND state.step = 0)
            OR (started_at != NONE AND history_seq != NONE AND history_seq <= context.last_completion_seq
                AND state.continuation != NONE))
        AND ((status = 'inputRequired' AND state.pending_input.event.task = id
            AND state.pending_input.event.seq <= last_seq AND state.pending_input.event.kind = 'inputRequired'
            AND state.pending_input.event.context = context AND state.pending_input.event.visibility = 'public'
            AND ((state.pending_input.source = NONE
                AND state.pending_input.resume = NONE AND state.pending_input.event.data.sourceTaskId = NONE)
                OR (parent = NONE AND state.pending_input.resume != NONE
                    AND state.pending_input.source IN state.waiting_for
                    AND state.pending_input.source.status = 'inputRequired'
                    AND state.pending_input.source = type::record('agent_task', state.pending_input.event.data.sourceTaskId)))
            AND state.pending_input.call_id = state.pending_input.event.data.callId
            AND state.pending_input.expires_at = expires_at)
            OR (status != 'inputRequired' AND state.pending_input = NONE))
        AND ((state.pending_approval = NONE AND status != 'approvalRequired')
            OR (state.pending_approval.volatile = false AND state.pending_approval.event.task = id
            AND state.pending_approval.call_id = state.pending_approval.event.data.callId
            AND ((status = 'approvalRequired' AND state.pending_approval.event.seq <= last_seq
                AND state.pending_approval.expires_at = expires_at AND state.pending_approval.decision = NONE)
                OR (status IN ['submitted','paused'] AND state.pending_approval.decision.task = id
                    AND state.pending_approval.decision.data.callId = state.pending_approval.call_id))))
        AND state.tools = request.tools
        AND state.hooks = request.hooks.map(|$hook| $hook.binding)
        AND request.input_event.task = id AND request.input_event.seq = 2
        AND request.input_event = type::record('agent_event', 'e' + record::id(id) + '-2') {
        { executor: record::id(executor ?? owner),
          owner_hash: owner_version.config_hash, executor_hash: executor_version.config_hash,
          waiting_for: state.waiting_for.map(|$child| record::id($child)),
          remote: state.remote, recipient: request.artifact_recipient, a2a: request.a2a, client_context: request.client_context,
          inputs: state.inputs.map(|$v| {
              RETURN { id: $v.file_id, owner: record::id($v.artifact.context.owner),
                  context: record::id($v.artifact.context), name: $v.artifact.name, number: $v.version,
                  at: time::millis($v.created_at), sequence: $v.sequence, size: $v.size, mime: $v.mime_type,
                  checksum: $v.checksum, metadata: $v.metadata, location: $v.content_ref,
                  task_id: IF $v.task != NONE { record::id($v.task) } ELSE { NULL },
                  mode: $v.artifact.context.concurrency };
          }),
          input_job: request.input_question != NONE,
          handler: IF state.pending_input.handler != NONE { record::id(state.pending_input.handler) },
          jobs: IF parent = NONE AND status = 'inputRequired' AND (owner_version.settings.input_handler ?? '') != '' {
              (SELECT record::id(id) AS tid, finished_at != NONE AS finished,
                  (owner = $parent.owner AND initiator = $parent.initiator AND request.direct_registration = false
                    AND (finished_at != NONE) = (status IN ['completed','failed','expired','canceled','rejected'])
                    AND owner_version.agent = owner AND owner_version.config_hash = $parent.owner_version.config_hash
                    AND request.input_event = type::record('agent_event', 'e' + record::id(id) + '-2')
                    AND request.input_event.task = id AND request.input_event.context = context
                    AND request.input_event.kind = 'message' AND request.input_event.seq = 2
                    AND request.input_event.visibility = 'public' AND request.input_event.data.message.role = 'user'
                    AND ((executor = NONE AND status IN ['created','canceled','rejected'])
                        OR (executor = type::record('agent', $parent.owner_version.settings.input_handler)
                            AND executor_version.agent = executor AND executor_version.config_hash =
                                type::record('agent_version', [executor, executor.current_version]).config_hash))
                    AND (status != 'completed' OR (result_event.task = id AND result_event.context = context
                        AND result_event.agent = executor AND result_event.kind = 'final'
                        AND result_event.visibility = 'public' AND result_event.seq = last_seq))) AS valid,
                  request.input_event.data.message.content AS question,
                  IF status = 'completed' { result_event.data } AS reply
               FROM agent_task WHERE parent = $parent.id AND request.input_question = $parent.state.pending_input.event LIMIT 2)
          },
          question: IF state.pending_input != NONE { record::id(state.pending_input.event) },
          resume: state.pending_input.resume, deferred: state.deferred, signature: state.signature, status: status, revision: revision, last_seq: last_seq, last_write: last_write,
          started: IF started_at != NONE { time::millis(started_at) },
          expires: IF expires_at != NONE { time::millis(expires_at) },
          history_until: state.history_until, continuation: state.continuation,
          calls: (SELECT record::id(id) AS cid, state, target, tool_call_id, step,
                    IF approval_event != NONE { record::id(approval_event) } AS decision
                FROM agent_call WHERE task = $parent.id
                AND (state = 'dispatched' OR record::id(id) = $parent.state.continuation.call_id) LIMIT 2),
          prompt_events: state.prompt_events.map(|$event| record::id($event)),
          approval: IF state.pending_approval != NONE { record::id(state.pending_approval.event) },
          decision: IF state.pending_approval.decision != NONE { record::id(state.pending_approval.decision) },
          created: time::millis(created_at), priority: priority, limits: limits, usage: usage, tools: state.tools, hooks: state.hooks,
          metadata: request.metadata, require_approval: request.require_approval, detached: request.detached }
    } AS queued
FROM (SELECT *, type::record('agent_execution', record::id(id)) AS state
      FROM agent_task WHERE finished_at = NONE
        AND (owner_version.settings.builder ?? '') = $builder)
ORDER BY submission, tid
