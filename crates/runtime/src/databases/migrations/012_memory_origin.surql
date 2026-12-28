DEFINE FIELD user_origin ON memory_entry TYPE option<record<memory_scope>>;

-- Older snapshots preserved local entry IDs but converted a task's scope to shared.
-- Process parents first so a second-generation copy inherits the same origin.
FOR $copy IN (SELECT id, cloned_from, cloned_at FROM memory WHERE cloned_from != NONE ORDER BY cloned_at) {
    LET $scopes = SELECT VALUE id FROM memory_scope WHERE memory = $copy.cloned_from;
    LET $shared = type::record('memory_scope', [$copy.id, 'shared', '']);
    FOR $item IN (SELECT VALUE id FROM memory_entry WHERE scope = $shared) {
        LET $local = record::id($item)[1];
        LET $candidates = $scopes.map(|$scope| type::record('memory_entry', [$scope, $local]));
        LET $matches = SELECT scope, user_origin FROM $candidates WHERE scope IN $scopes;
        LET $origin = IF array::len($matches) = 1 {
            LET $source_entry = $matches[0];
            IF $source_entry.scope.kind = 'user' { $source_entry.scope } ELSE { $source_entry.user_origin }
        } ELSE IF array::len($matches) = 0 {
            -- The original may already have expired. Authenticate its first version via its task.
            LET $v = type::record('memory_version', [$item, 1]);
            IF $v.created_at <= $copy.cloned_at AND $v.source.taskId != NONE {
                LET $job = type::record('agent_task', $v.source.taskId);
                LET $key = record::id($copy.cloned_from);
                IF $job.context = type::record('agent_context', $v.source.contextId)
                    AND array::len(($job.owner_version.settings.memory ?? []).filter(|$b| $b.id = $key AND $b.scope = 'user')) = 1 {
                    (SELECT VALUE id FROM memory_scope WHERE memory = $copy.cloned_from
                        AND kind = 'user' AND string::concat('principal:',subject) = $job.initiator LIMIT 1)[0]
                }
            }
        };
        IF $origin != NONE { UPDATE $item SET user_origin = $origin RETURN NONE; };
    };
};
