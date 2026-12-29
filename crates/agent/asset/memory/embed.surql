BEGIN TRANSACTION;
LET $scope = (SELECT VALUE id FROM memory_scope
    WHERE memory = type::record('memory',$resource) AND memory.state = 'active'
        AND kind = $kind AND subject = $subject LIMIT 1)[0];
IF $scope = NONE { THROW 'Inactive memory scope' };
FOR $item IN $items {
    LET $entry = type::record('memory_entry', [$scope, $item.id]);
    LET $head = SELECT scope, current_version FROM ONLY $entry FOR UPDATE;
    IF $head.scope = $scope AND $head.current_version = $item.version {
        LET $ref = type::record('memory_version', [$entry, $item.version]);
        IF $ref.entry != $entry OR $ref.version != $item.version { THROW 'Missing memory version' };
        UPSERT type::record('memory_embedding', [$entry, $item.version])
            SET version = $ref, model = $stamp, vector = $item.vector, created_at = time::now() RETURN NONE;
    };
};
COMMIT TRANSACTION;
