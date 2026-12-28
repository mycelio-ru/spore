LET $scope = (SELECT VALUE id FROM memory_scope
    WHERE memory = type::record('memory', $resource) AND memory.state = 'active'
        AND kind = $kind AND subject = $subject LIMIT 1)[0];
RETURN IF $scope = NONE {
    []
} ELSE {
    LET $refs = IF $picked != NONE {
        $picked.map(|$p| type::record('memory_version',
            [type::record('memory_entry', [$scope, $p.id]), $p.version]))
    } ELSE {
        (SELECT VALUE type::record('memory_version', [id, current_version])
            FROM memory_entry WHERE scope = $scope AND record::id(id)[0] = $scope)
    };
    LET $obsolete = SELECT VALUE out FROM memory_relation
        WHERE scope = $scope AND kind = 'supersedes'
            AND in.scope = $scope AND out.scope = $scope
            AND record::id(in)[0] = $scope AND record::id(out)[0] = $scope;
    LET $terms = IF $query != NONE { search::analyze('memory_text', $query) };
    LET $rows = SELECT record::id(entry)[1] AS id, version, key, content, importance,
        entry.pinned AS pinned, time::millis(created_at) AS updated,
        IF $terms = NONE { 0 } ELSE {
            array::len(array::intersect($terms, search::analyze('memory_text',
                string::concat(key ?? '', ' ', type::string(tags), ' ', type::string(content)))))
        } AS score
        FROM $refs WHERE entry.scope = $scope AND record::id(entry)[0] = $scope
            AND version = entry.current_version AND entry NOT IN $obsolete
            AND (expires_at = NONE OR expires_at > time::now());
    (SELECT * FROM $rows WHERE $terms = NONE OR pinned OR score > 0)
}
