LET $target = type::record('memory', $destination);
LET $now = time::now();
CREATE $target SET state = 'active', created_at = $now, limits = $root.limits, cloned_from = $root, cloned_at = $now RETURN NONE;
LET $scopes = SELECT id, kind, subject, created_at FROM memory_scope WHERE memory = $root AND
    (($tid = NONE AND kind IN ['shared','named']) OR ($tid != NONE AND id = $found));
FOR $original IN $scopes {
    -- A task can export only its own view. Its private copy opens at copy.entries.
    LET $new_kind = IF $tid = NONE { $original.kind } ELSE { 'shared' };
    LET $new_subject = IF $tid = NONE { $original.subject } ELSE { '' };
    LET $scope = type::record('memory_scope', [$target, $new_kind, $new_subject]);
    CREATE $scope SET memory = $target, kind = $new_kind, subject = $new_subject,
        created_at = $original.created_at RETURN NONE;
    FOR $item IN (SELECT * FROM memory_entry WHERE scope = $original.id) {
        IF record::id($item.id)[0] != $original.id { THROW 'Invalid memory entry scope' };
        LET $entry = type::record('memory_entry', [$scope, record::id($item.id)[1]]);
        LET $origin = IF $original.kind = 'user' { $original.id } ELSE { $item.user_origin };
        CREATE $entry CONTENT object::extend(object::remove($item, 'id'),
            {scope: $scope, user_origin: $origin}) RETURN NONE;
        LET $versions = SELECT * FROM memory_version WHERE entry = $item.id;
        IF array::len($versions) != $item.current_version { THROW 'Incomplete memory history' };
        FOR $v IN $versions {
            IF $v.version < 1 OR $v.version > $item.current_version { THROW 'Invalid memory version' };
            LET $version = type::record('memory_version', [$entry, $v.version]);
            CREATE $version CONTENT object::extend(object::remove($v, 'id'), {entry: $entry}) RETURN NONE;
            LET $cached = (SELECT * FROM memory_embedding WHERE version = $v.id LIMIT 1)[0];
            IF $cached != NONE {
                CREATE type::record('memory_embedding', [$entry, $v.version])
                    SET version = $version, model = $cached.model, vector = $cached.vector,
                    created_at = $cached.created_at RETURN NONE;
            };
        };
    };
    FOR $edge IN (SELECT * FROM memory_relation WHERE scope = $original.id) {
        IF record::id($edge.id)[0] != $original.id
            OR record::id($edge.in)[0] != $original.id OR record::id($edge.out)[0] != $original.id
            OR $edge.in.scope != $original.id OR $edge.out.scope != $original.id {
            THROW 'Invalid memory relation scope';
        };
        LET $left = type::record('memory_entry', [$scope, record::id($edge.in)[1]]);
        LET $right = type::record('memory_entry', [$scope, record::id($edge.out)[1]]);
        RELATE $left->memory_relation->$right
            SET id = type::record('memory_relation', [$scope, record::id($edge.id)[1]]),
            scope = $scope, kind = $edge.kind, source = $edge.source, created_at = $edge.created_at RETURN NONE;
    };
};
RETURN $destination;
COMMIT TRANSACTION;
