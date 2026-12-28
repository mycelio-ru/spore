LET $scope = $found;
LET $edge_id = type::record('memory_relation', [$scope, $edge]);
LET $saved = IF $remove { (SELECT in, out, scope FROM ONLY $edge_id FOR UPDATE) };
LET $left = IF $remove { $saved.in } ELSE { type::record('memory_entry', [$scope, $start]) };
LET $right = IF $remove { $saved.out } ELSE { type::record('memory_entry', [$scope, $end]) };
LET $result = IF $scope = NONE OR ($remove AND $saved.scope != $scope)
    OR $left.scope != $scope OR $right.scope != $scope
    OR record::id($left)[0] != $scope OR record::id($right)[0] != $scope {
    'missing'
} ELSE IF $remove {
    DELETE $edge_id RETURN NONE;
    'ok'
} ELSE IF $label = 'supersedes' AND ($left = $right OR $left IN
    $right.{..+collect}(->(memory_relation WHERE scope = $scope AND kind = 'supersedes')
        ->(memory_entry WHERE scope = $scope AND record::id(id)[0] = $scope))) {
    'cycle'
} ELSE {
    RELATE $left->memory_relation->$right SET id = $edge_id, scope = $scope, kind = $label,
        source = $source, created_at = time::now() RETURN NONE;
    'ok'
};
RETURN $result;
COMMIT TRANSACTION;
