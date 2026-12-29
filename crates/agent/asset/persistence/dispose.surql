BEGIN TRANSACTION;
FOR $spec IN $agents {
    LET $identity = type::record('agent', $spec.id);
    LET $previous = SELECT * FROM ONLY $identity FOR UPDATE;
    IF $previous.kind != 'temporary' OR $previous.creator != $spec.creator {
        THROW 'Agent identity conflict';
    };
    IF $previous.disposed_at = NONE {
        UPDATE $identity SET disposed_at = time::now();
    };
};
COMMIT TRANSACTION;
