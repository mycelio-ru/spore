BEGIN TRANSACTION;
LET $root = type::record('memory', $resource);
LET $state = SELECT state FROM ONLY $root FOR UPDATE;
IF $state.state != 'active' { THROW 'Inactive memory' };
LET $scope = type::record('memory_scope', [$root, 'user', $subject]);
LET $area = SELECT memory, kind, subject FROM ONLY $scope FOR UPDATE;
IF $area != NONE AND ($area.memory != $root OR $area.kind != 'user' OR $area.subject != $subject) {
    THROW 'Invalid user scope';
};

-- Fence even unfinished tasks. Their final transition must not recreate a removed plan.
LET $jobs = SELECT id, request.extractions AS plans FROM agent_task
    WHERE initiator = $initiator AND $resource NOT IN (request.forgotten_memory ?? [])
        AND array::len((owner_version.settings.memory ?? []).filter(|$b| $b.id = $resource AND $b.scope = 'user')) > 0
    FOR UPDATE;
FOR $job IN $jobs {
    LET $rest = ($job.plans ?? []).filter(|$p| $p.resource != $resource);
    UPDATE $job.id SET request.extractions = IF array::len($rest) > 0 { $rest },
        request.forgotten_memory = array::append(request.forgotten_memory ?? [], $resource) RETURN NONE;
};
DELETE memory_extraction WHERE scope = $scope RETURN NONE;
LET $entries = SELECT VALUE id FROM memory_entry WHERE scope = $scope OR user_origin = $scope FOR UPDATE;
FOR $entry IN $entries { fn::memory_forget($entry); };
DELETE $scope RETURN NONE;
RETURN SELECT VALUE record::id(id) FROM $jobs WHERE plans != NONE;
COMMIT TRANSACTION;
