BEGIN TRANSACTION;
LET $identity = type::record('agent',$owner);
LET $jobs = $tree.map(|$item| type::record('agent_task',$item.tid));
LET $subject = $jobs[0].initiator;
FOR $item IN $tree {
    LET $job = type::record('agent_task',$item.tid);
    LET $row = SELECT owner, initiator, context, parent, revision, finished_at, status, completion_seq, request.extractions
        FROM ONLY $job FOR UPDATE;
    LET $dialog = $row.context;
    LET $ctx = SELECT owner, initiator FROM ONLY $dialog FOR UPDATE;
    LET $parent_ref = IF $item.parent != NULL { type::record('agent_task',$item.parent) };
    IF $row.request.extractions != NONE OR $row.owner != $identity OR $row.initiator != $subject OR $row.parent != $parent_ref
        OR $ctx.owner != $identity OR $ctx.initiator != $subject
        OR $row.revision != $item.revision OR $row.finished_at != time::from_millis($item.finished)
        OR $row.status NOT IN ['completed','failed','expired','rejected','canceled']
        OR record::exists(type::record('agent_execution',$item.tid)) {
        THROW 'Task changed during cleanup';
    };
    -- A suspended task will rebuild its original dialogue from this boundary on restart.
    IF $row.completion_seq != NONE AND array::len(SELECT id FROM agent_task WHERE context=$dialog
        AND finished_at=NONE AND history_seq >= $row.completion_seq LIMIT 1)>0 {
        THROW 'Task history still in use';
    };
};
IF array::len(SELECT id FROM agent_task WHERE parent IN $jobs AND id NOT IN $jobs LIMIT 1)>0
    OR array::len(SELECT id FROM agent_execution WHERE task IN $jobs OR waiting_for.any(|$v| $v IN $jobs) LIMIT 1)>0
    OR array::len(SELECT id FROM a2a_incoming WHERE task IN $jobs AND (owner != $identity OR initiator != $subject) LIMIT 1)>0
    OR array::len(SELECT id FROM memory_extraction WHERE task IN $jobs AND state NOT IN ['completed','failed','canceled'] LIMIT 1)>0
    OR array::len(SELECT id FROM agent_call WHERE task IN $jobs AND state NOT IN ['completed','failed','canceled'] LIMIT 1)>0 {
    THROW 'Task tree still in use';
};
UPDATE a2a_incoming SET retired_task_id=record::id(task), task=NONE, event=NONE, upload_digest=NONE, output_modes=[]
    WHERE task IN $jobs RETURN NONE;
DELETE memory_extraction WHERE task IN $jobs RETURN NONE;
DELETE agent_call WHERE task IN $jobs RETURN NONE;
DELETE agent_event WHERE task IN $jobs RETURN NONE;
DELETE agent_task WHERE id IN $jobs RETURN NONE;
COMMIT TRANSACTION;
