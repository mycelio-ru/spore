BEGIN TRANSACTION;
FOR $spec IN $agents {
    LET $identity = type::record('agent', $spec.id);
    LET $previous = SELECT * FROM ONLY $identity FOR UPDATE;
    LET $creator = IF $spec.kind = 'temporary' { $spec.creator } ELSE { NONE };
    LET $parent_ref = IF $spec.parent != NONE AND $spec.parent != NULL { type::record('agent', $spec.parent) } ELSE { NONE };
    IF $previous != NONE AND (
        $previous.creator != $creator OR $previous.parent != $parent_ref
        OR ($previous.kind = 'temporary') != ($spec.kind = 'temporary')
        OR ($creator = NONE AND $previous.disposed_at != NONE)
    ) {
        THROW 'Agent identity conflict';
    };
    LET $number = $previous.current_version ?? 0;
    LET $current = type::record('agent_version', [$identity, $number]);
    IF $previous != NONE AND ($current.agent != $identity OR $current.version != $number) {
        THROW 'Invalid current agent version';
    };
    IF $previous = NONE OR $current.config_hash != $spec.config_hash {
        LET $next = $number + 1;
        IF $previous = NONE {
            CREATE $identity SET kind = $spec.kind, creator = $creator, parent = $parent_ref, current_version = $next, created_at = time::now();
        } ELSE {
            UPDATE $identity SET kind = $spec.kind, current_version = $next, disposed_at = NONE;
        };
        CREATE type::record('agent_version', [$identity, $next]) SET
            agent = $identity, version = $next, config_hash = $spec.config_hash,
            model = $spec.model, instruction = $spec.instruction, tools = $spec.tools,
            settings = $spec.settings, created_at = time::now();
    } ELSE IF $previous.disposed_at != NONE {
        UPDATE $identity SET disposed_at = NONE;
    };
};
COMMIT TRANSACTION;
