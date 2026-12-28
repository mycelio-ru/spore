DEFINE FIELD limits ON memory TYPE option<object> FLEXIBLE;
DEFINE FIELD entry_count ON memory TYPE option<int> DEFAULT 0;
DEFINE FIELD storage_bytes ON memory TYPE option<int> DEFAULT 0;

-- Use the same logical payload for new versions, old databases and independent copies.
DEFINE FUNCTION fn::memory_bytes($v: object) -> int {
    RETURN bytes::len(<bytes>encoding::json::encode([
        $v.key, $v.kind, $v.content, $v.metadata, $v.tags, $v.importance,
        $v.expires_at, $v.source, $v.artifacts
    ]));
} PERMISSIONS NONE;

FOR $root IN (SELECT VALUE id FROM memory) {
    LET $scopes = SELECT VALUE id FROM memory_scope WHERE memory = $root;
    LET $entries = SELECT VALUE id FROM memory_entry WHERE scope IN $scopes;
    LET $sizes = SELECT VALUE fn::memory_bytes($this) FROM memory_version WHERE entry IN $entries;
    UPDATE $root SET entry_count = array::len($entries), storage_bytes = math::sum($sizes) RETURN NONE;
};

DEFINE EVENT memory_count ON TABLE memory_entry WHEN $event IN ['CREATE','DELETE'] THEN {
    LET $root = ($after.scope ?? $before.scope).memory;
    UPDATE $root SET entry_count += IF $event = 'CREATE' { 1 } ELSE { -1 } RETURN NONE;
};
DEFINE EVENT memory_size ON TABLE memory_version WHEN $event IN ['CREATE','DELETE'] THEN {
    LET $root = ($after.entry ?? $before.entry).scope.memory;
    UPDATE $root SET storage_bytes += IF $event = 'CREATE' { fn::memory_bytes($after) }
        ELSE { -fn::memory_bytes($before) } RETURN NONE;
};

DEFINE FUNCTION fn::memory_forget($entry: record<memory_entry>) {
    LET $versions = SELECT VALUE id FROM memory_version WHERE entry = $entry;
    DELETE memory_embedding WHERE version IN $versions RETURN NONE;
    DELETE memory_version WHERE entry = $entry RETURN NONE;
    -- Deleting the endpoint also removes its incoming and outgoing graph edges.
    DELETE $entry RETURN NONE;
} PERMISSIONS NONE;

-- A superseding fact is retained while dropping it would revive another fact.
DEFINE FUNCTION fn::memory_due($root: record<memory>, $scope: option<record>, $keep: option<record>) {
    LET $cutoff = time::now() - 1d;
    LET $scopes = SELECT VALUE id FROM memory_scope WHERE memory = $root AND ($scope = NONE OR id = $scope);
    LET $edges = SELECT in, out, created_at FROM memory_relation
        WHERE scope IN $scopes AND kind = 'supersedes' AND in.scope = scope AND out.scope = scope
        AND record::id(in)[0] = scope AND record::id(out)[0] = scope;
    LET $old = SELECT VALUE out FROM $edges WHERE created_at <= $cutoff;
    LET $protected = SELECT VALUE in FROM $edges;
    RETURN SELECT VALUE id FROM memory_entry WHERE scope IN $scopes AND record::id(id)[0] = scope
        AND pinned = false AND id != $keep AND updated_at <= $cutoff AND id NOT IN $protected
        AND (id IN $old OR (type::record('memory_version',[id,current_version]).expires_at ?? time::now()) <= $cutoff)
        LIMIT 256 FOR UPDATE;
} PERMISSIONS NONE;

DEFINE FUNCTION fn::memory_admit($root: record<memory>, $scope: record<memory_scope>,
    $versions: array<object>, $keep: option<record>) -> string {
    LET $state = SELECT entry_count, storage_bytes, limits FROM ONLY $root FOR UPDATE;
    LET $limits = $state.limits;
    LET $sizes = $versions.map(|$v| fn::memory_bytes($v));
    IF math::max($sizes) > $limits.max_entry_bytes { RETURN 'MEMORY_ENTRY_TOO_LARGE' };
    LET $count = $state.entry_count + IF $keep = NONE { array::len($sizes) } ELSE { 0 };
    LET $bytes = $state.storage_bytes + math::sum($sizes);
    IF $count <= $limits.max_entries AND $bytes <= $limits.max_storage_bytes { RETURN 'ok' };
    LET $due = fn::memory_due($root, $scope, $keep);
    IF $count - array::len($due) > $limits.max_entries { RETURN 'MEMORY_ENTRY_LIMIT' };
    LET $freed = SELECT VALUE fn::memory_bytes($this) FROM memory_version WHERE entry IN $due;
    IF $bytes - math::sum($freed) > $limits.max_storage_bytes { RETURN 'MEMORY_STORAGE_LIMIT' };
    FOR $entry IN $due { fn::memory_forget($entry); };
    RETURN 'ok';
} PERMISSIONS NONE;
