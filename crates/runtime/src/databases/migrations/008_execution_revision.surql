DEFINE FIELD revision ON agent_execution TYPE int;
-- Earlier runtimes only had a recovery journal. Never infer a safe replay point from status.
FOR $job IN (SELECT id, revision, status, usage, history_seq, request FROM agent_task WHERE finished_at = NONE) {
    CREATE type::record('agent_execution', record::id($job.id)) SET
        task = $job.id, revision = $job.revision, phase = $job.status, step = $job.usage.steps,
        history_until = $job.history_seq ?? 0, prompt_events = [$job.request.input_event],
        tools = $job.request.tools ?? [], hooks = ($job.request.hooks ?? []).map(|$hook| $hook.binding),
        inputs = ($job.request.artifacts ?? []).map(|$part| type::record('agent_artifact_version', $part.id)),
        waiting_for = [], signature = 'legacy', updated_at = time::now() RETURN NONE;
};
