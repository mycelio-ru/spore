BEGIN TRANSACTION;
FOR $part IN $versions {
    LET $version = type::record('agent_artifact_version', $part.id);
    LET $saved = SELECT * FROM ONLY $version FOR UPDATE;
    LET $dialog = type::record('agent_context', $part.context);
    LET $identity = type::record('agent', $part.owner);
    IF $dialog.owner != $identity OR $dialog.initiator != $part.subject
        OR $saved.artifact != type::record('agent_artifact', [$dialog, $part.name])
        OR $saved.file_id != $part.id OR $saved.version != $part.number
        OR $saved.checksum != $part.checksum OR $saved.size != $part.size
        OR $saved.content_ref != $part.location OR $saved.pinned != $part.pinned
        OR ($saved.task != NONE AND record::exists($saved.task) AND
            ($saved.task.context != $dialog OR $saved.task.owner != $identity
             OR $saved.task.initiator != $part.subject OR $saved.task.finished_at = NONE))
        OR array::len(SELECT id FROM agent_execution WHERE $version IN inputs LIMIT 1) > 0
        OR array::len(SELECT id FROM memory_version WHERE $version IN artifacts LIMIT 1) > 0
        OR array::len(SELECT id FROM agent_artifact_version WHERE id != $version AND
            (file_id = $part.id OR content_ref = $part.location) LIMIT 1) > 0 {
        THROW 'Artifact changed or still referenced';
    };
    IF $part.location.volume != '' {
        LET $intent = type::record('agent_artifact_pending', $part.id);
        DELETE $intent WHERE phase = 'published' AND owner = $identity RETURN NONE;
        CREATE $intent SET owner = $identity, volume = $part.location.volume, path = $part.location.path,
            size = $part.size, checksum = $part.checksum, phase = 'discarding' RETURN NONE;
    };
    DELETE $version RETURN NONE;
};
COMMIT TRANSACTION;
