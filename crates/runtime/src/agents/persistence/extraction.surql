BEGIN TRANSACTION;
LET $job = type::record('agent_task',$tid);
LET $task = SELECT request.extractions, request.forgotten_memory, status, revision, owner, executor, initiator, context, last_seq
    FROM ONLY $job FOR UPDATE;
IF $task.request.extractions != NONE AND $plan IN $task.request.extractions
    AND $resource NOT IN ($task.request.forgotten_memory ?? []) {
    IF $task.status != 'completed' OR $task.revision != $revision OR $task.last_seq != $last+2
        OR $task.owner != type::record('agent',$owner) OR $task.executor != type::record('agent',$executor)
        OR $task.initiator != $initiator OR $task.context.owner != $task.owner OR $task.context.initiator != $initiator {
        THROW 'Extraction source changed';
    };
    LET $root = type::record('memory',$resource);
    LET $scope = type::record('memory_scope',[$root,$kind,$subject]);
    LET $range = type::record('memory_extraction',[$scope,$job,2,$last]);
    LET $now = time::now();
    LET $payloads = ($items ?? []).map(|$fact| {
        key: IF $fact.key != NULL { $fact.key }, kind: 'semantic', content: $fact.content,
        metadata: {}, tags: [], importance: 1, artifacts: [],
        source: {agentId:$executor,contextId:record::id($task.context),taskId:$tid,messageId:$fact.message}
    });
    LET $result = IF $failure != NONE { $failure } ELSE IF array::len($payloads) = 0 { 'ok' }
        ELSE { fn::memory_admit($root, $scope, $payloads, NONE) };
    IF $result = 'ok' AND array::len($payloads) > 0 {
        LET $memory = SELECT state FROM ONLY $root FOR UPDATE;
        IF $memory.state != 'active' { THROW 'Inactive memory' };
        LET $area = SELECT memory, kind, subject FROM ONLY $scope FOR UPDATE;
        IF $area = NONE {
            CREATE $scope SET memory=$root, kind=$kind, subject=$subject, created_at=$now RETURN NONE;
        } ELSE IF $area.memory != $root OR $area.kind != $kind OR $area.subject != $subject {
            THROW 'Invalid extraction scope';
        };
        FOR $i IN 0..array::len($items) {
            LET $fact = $items[$i];
            LET $source = SELECT task, context, seq, kind, visibility, data.message
                FROM ONLY type::record('agent_event',$fact.event) FOR UPDATE;
            IF $source.task != $job OR $source.context != $task.context OR $source.seq < 2 OR $source.seq > $last
                OR $source.visibility != 'public' OR $source.kind != 'message' OR $source.data.message.role != 'user'
                OR $source.data.message.id != $fact.message { THROW 'Invalid extraction source' };
            LET $entry = type::record('memory_entry',[$scope,$fact.id]);
            CREATE $entry SET scope=$scope, current_version=1, pinned=false, created_at=$now, updated_at=$now RETURN NONE;
            CREATE type::record('memory_version',[$entry,1]) CONTENT object::extend($payloads[$i],
                {entry:$entry, version:1, created_at:$now}) RETURN NONE;
        };
    };
    CREATE $range SET scope=$scope, task=$job, first_seq=2, last_seq=$last,
        state=IF $result='ok' { 'completed' } ELSE { 'failed' }, limits=$plan,
        usage=$usage, error=IF $result!='ok' { {code:$result} }, updated_at=$now RETURN NONE;
    LET $remaining = $task.request.extractions.filter(|$item| $item.resource != $resource);
    UPDATE $job SET request.extractions = IF array::len($remaining)>0 { $remaining } RETURN NONE;
};
COMMIT TRANSACTION;
