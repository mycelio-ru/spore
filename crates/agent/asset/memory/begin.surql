BEGIN TRANSACTION;
LET $root = type::record('memory', $resource);
LET $row = SELECT state FROM ONLY $root FOR UPDATE;
IF $row.state != 'active' { THROW 'Inactive memory' };
LET $source = IF $tid != NONE {
    LET $task = SELECT owner, executor, revision, context, last_seq, request.forgotten_memory FROM ONLY type::record('agent_task',$tid) FOR UPDATE;
    IF $task.owner != type::record('agent',$owner) OR $task.revision != $revision {
        THROW 'Task assignment changed';
    };
    IF $kind = 'user' AND $resource IN ($task.request.forgotten_memory ?? []) {
        THROW 'User memory was cleared';
    };
    IF $data.messageId != NONE {
        LET $message = SELECT task, context, kind, visibility, seq, data.message.id AS mid
            FROM ONLY type::record('agent_event', $event) FOR UPDATE;
        IF $message.task != type::record('agent_task',$tid) OR $message.context != $task.context
            OR $message.kind != 'message' OR $message.visibility != 'public'
            OR $message.seq > $task.last_seq OR $message.mid != $data.messageId {
            THROW 'Invalid source message';
        };
    };
    { agentId: record::id($task.executor ?? $task.owner), contextId: record::id($task.context),
      taskId: $tid, messageId: $data.messageId }
} ELSE { {} };
LET $found = (SELECT VALUE id FROM memory_scope
    WHERE memory = $root AND kind = $kind AND subject = $subject LIMIT 1)[0];
