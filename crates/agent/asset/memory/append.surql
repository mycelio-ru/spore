LET $parts = $data.artifacts ?? [];
FOR $part IN $parts {
    LET $version = SELECT file_id, version, artifact, content_ref FROM ONLY
        type::record('agent_artifact_version', $part.id) FOR UPDATE;
    LET $dialog = type::record('agent_context', $part.context);
    IF $version.file_id != $part.id OR $version.version != $part.version
        OR $version.artifact != type::record('agent_artifact', [$dialog, $part.name])
        OR $version.artifact.context != $dialog OR $version.artifact.name != $part.name
        OR $dialog.owner != type::record('agent', $part.owner)
        OR ($tid != NONE AND $dialog.initiator != type::record('agent_task',$tid).initiator)
        OR $version.content_ref.volume = '' {
        THROW 'Invalid persistent artifact';
    };
};
LET $scope = $found ?? type::record('memory_scope', [$root, $kind, $subject]);
LET $now = time::now();
LET $entry = type::record('memory_entry', [$scope, $local]);
LET $current = IF $expected = 0 { 0 } ELSE {
    LET $saved = SELECT scope, current_version FROM ONLY $entry FOR UPDATE;
    IF $found = NONE OR $saved.scope != $scope { 0 } ELSE { $saved.current_version }
};
LET $result = IF $expected != 0 AND $current = 0 {
    'missing'
} ELSE IF $current != $expected {
    false
} ELSE {
    LET $payload = IF $expected = 0 {
        {key: $data.key, kind: $data.kind ?? 'semantic', content: $data.content,
         metadata: $data.metadata ?? {}, tags: $data.tags ?? [], importance: $data.importance ?? 1,
         expires_at: IF $data.expiresAt != NONE { time::from_millis($data.expiresAt) },
         source: $source, artifacts: $parts.map(|$part| type::record('agent_artifact_version', $part.id))}
    } ELSE {
        LET $old = (SELECT key, kind, content, metadata, tags, importance, expires_at, source, artifacts
            FROM memory_version WHERE entry = $entry AND version = $base LIMIT 1 FOR UPDATE)[0];
        IF $old = NONE OR $base > $current { THROW 'Missing memory version' };
        IF $replace_content = true { object::extend($old, {content: $replacement}) } ELSE { $old }
    };
    LET $admission = fn::memory_admit($root, $scope, [$payload], IF $expected != 0 { $entry });
    IF $admission != 'ok' {
        $admission
    } ELSE {
        LET $next = $current + 1;
        IF $expected = 0 {
            IF $found = NONE {
                IF $kind = 'named' { THROW 'Missing named memory scope' };
                CREATE $scope SET memory = $root, kind = $kind, subject = $subject, created_at = $now RETURN NONE;
            };
            CREATE $entry SET scope = $scope, current_version = 1, pinned = false,
                created_at = $now, updated_at = $now RETURN NONE;
        } ELSE {
            UPDATE $entry SET current_version = $next, updated_at = $now RETURN NONE;
        };
        CREATE type::record('memory_version', [$entry, $next]) CONTENT object::extend($payload,
            {entry: $entry, version: $next, created_at: $now}) RETURN NONE;
        true
    }
};
RETURN $result;
COMMIT TRANSACTION;
