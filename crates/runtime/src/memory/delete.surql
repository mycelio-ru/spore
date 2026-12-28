LET $entry = type::record('memory_entry', [$found, $local]);
LET $head = SELECT scope, current_version, pinned FROM ONLY $entry FOR UPDATE;
LET $result = IF $found = NONE OR $head.scope != $found {
    'missing'
} ELSE IF $head.current_version != $expected {
    'conflict'
} ELSE IF $pin != NONE {
    UPDATE $entry SET pinned = $pin RETURN NONE;
    'ok'
} ELSE IF $head.pinned {
    'pinned'
} ELSE {
    fn::memory_forget($entry);
    'ok'
};
RETURN $result;
COMMIT TRANSACTION;
