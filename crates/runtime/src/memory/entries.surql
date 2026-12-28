LET $scope = (SELECT VALUE id FROM memory_scope
    WHERE memory = type::record('memory',$resource) AND memory.state = 'active'
        AND kind = $kind AND subject = $subject LIMIT 1)[0];
RETURN IF $scope = NONE {
    []
} ELSE IF $ids != NONE {
    LET $refs = $ids.map(|$local| type::record('memory_entry', [$scope, $local]));
    (SELECT record::id(id)[1] AS id, current_version AS version FROM $refs WHERE scope = $scope)
} ELSE IF $relations = true OR $related != NONE {
    LET $origin = type::record('memory_entry', [$scope, $related]);
    LET $edges = SELECT id, in, out, kind, created_at, source FROM memory_relation
        WHERE scope = $scope AND record::id(id)[0] = $scope
        AND ($edge = NONE OR id = type::record('memory_relation', [$scope, $edge]))
        AND ($label = NONE OR kind = $label)
        AND ($related = NONE OR ($direction != 'in' AND in = $origin)
            OR ($direction != 'out' AND out = $origin))
        AND in.scope = $scope AND out.scope = $scope
        AND record::id(in)[0] = $scope AND record::id(out)[0] = $scope;
    IF $relations = true {
        (SELECT record::id(id)[1] AS id, record::id(in)[1] AS `from`, record::id(out)[1] AS `to`,
            kind AS type, time::millis(created_at) AS createdAt, source,
            IF source.taskId != NONE {
                LET $owner = type::record('agent_task', source.taskId).owner;
                IF $owner != NONE { record::id($owner) }
            } AS owner
            FROM $edges ORDER BY createdAt, id)
    } ELSE {
        LET $others = SELECT VALUE IF in = $origin { out } ELSE { in } FROM $edges;
        (SELECT record::id(entry)[1] AS id, version, 1.0 AS score, time::millis(entry.created_at) AS createdAt
            FROM memory_version WHERE entry IN $others AND entry.scope = $scope
            AND version = entry.current_version AND ($key = NONE OR key = $key)
            ORDER BY createdAt, id)
    }
} ELSE IF $stamp != NONE {
    LET $entries = SELECT VALUE id FROM memory_entry WHERE scope = $scope;
    LET $rows = SELECT id AS original, entry, version,
        type::record('memory_embedding', [entry, version]) AS cached
        FROM memory_version WHERE entry IN $entries AND record::id(entry)[0] = $scope
        AND version = entry.current_version AND ($key = NONE OR key = $key);
    IF $vector = NONE {
        (SELECT record::id(entry)[1] AS id, version,
            IF cached.model = $stamp AND cached.version = original { array::len(cached.vector) }
            ELSE { NONE } AS size,
            IF cached.model = $stamp AND cached.version = original { NONE }
            ELSE { type::string(original.content) } AS body
            FROM $rows ORDER BY id)
    } ELSE {
        (SELECT record::id(entry)[1] AS id, version, time::millis(entry.created_at) AS createdAt,
            vector::similarity::cosine(cached.vector, $vector) AS score
            FROM $rows WHERE cached.model = $stamp AND cached.version = original
            AND array::len(cached.vector) = array::len($vector) ORDER BY createdAt, id)
    }
} ELSE IF $query != NONE {
    LET $lower = string::lowercase($query);
    LET $hits = IF $fulltext {
        (SELECT entry, version, key, string::lowercase(type::string(content)) AS body
        FROM memory_version WHERE content @@ $query AND entry.scope = $scope AND version = entry.current_version)
    } ELSE {
        LET $entries = SELECT VALUE id FROM memory_entry WHERE scope = $scope;
        (SELECT entry, version, key, string::lowercase(type::string(content)) AS body
        FROM memory_version WHERE entry IN $entries AND version = entry.current_version
            AND string::lowercase(type::string(content)) CONTAINS $lower)
    };
    -- Keep scores independent of the term frequencies in other scopes and old versions.
    LET $ranked = SELECT record::id(entry)[1] AS id, version, time::millis(entry.created_at) AS createdAt,
        IF body = $lower { 1.0 } ELSE IF string::starts_with(body, $lower) { 0.75 }
        ELSE IF body CONTAINS $lower { 0.5 } ELSE { 0.25 } AS score
        FROM $hits WHERE record::id(entry)[0] = $scope AND ($key = NONE OR key = $key);
    (SELECT id, version, createdAt, score FROM $ranked WHERE score >= $threshold
        ORDER BY score DESC, createdAt, id)
} ELSE IF $history = true {
    (SELECT version, entry.current_version AS head
    FROM memory_version
    WHERE entry = type::record('memory_entry', [$scope, $local]) AND entry.scope = $scope
        AND version >= 1 AND version <= entry.current_version ORDER BY version)
} ELSE IF $version != NONE {
    (SELECT version, key, kind, content, tags, metadata, importance, entry.pinned AS pinned,
        IF $field = 'source' { source } AS source,
        IF $field = 'source' AND source.taskId != NONE {
            LET $owner = type::record('agent_task', source.taskId).owner;
            IF $owner != NONE { record::id($owner) }
        } AS owner,
        IF $field = 'artifacts' { artifacts.map(|$v| {
            id: record::id($v), version: $v.version, name: $v.artifact.name,
            context: record::id($v.artifact.context), owner: record::id($v.artifact.context.owner)
        }) } AS artifacts,
        time::millis(entry.created_at) AS createdAt, time::millis(created_at) AS updatedAt,
        IF expires_at != NONE { time::millis(expires_at) } AS expiresAt
    FROM memory_version
    WHERE entry = type::record('memory_entry', [$scope, $local])
        AND entry.scope = $scope AND version = $version AND version <= entry.current_version LIMIT 1)
} ELSE IF $detail = true {
    (SELECT record::id(entry)[1] AS id, version, key, kind, tags, content,
        IF expires_at != NONE { time::millis(expires_at) } AS expiresAt
    FROM memory_version
    WHERE entry = type::record('memory_entry', [$scope, $local])
        AND entry.scope = $scope AND version = entry.current_version LIMIT 1)
} ELSE IF $local != NONE {
    (SELECT version FROM memory_version
    WHERE entry = type::record('memory_entry', [$scope, $local])
        AND entry.scope = $scope AND version = entry.current_version LIMIT 1)
} ELSE {
    LET $entries = SELECT VALUE id FROM memory_entry WHERE scope = $scope;
    (SELECT record::id(entry)[1] AS id, version, key, time::millis(entry.created_at) AS createdAt
    FROM memory_version
    WHERE entry IN $entries AND record::id(entry)[0] = $scope
        AND version = entry.current_version AND ($key = NONE OR key = $key)
    ORDER BY createdAt, id)
}
