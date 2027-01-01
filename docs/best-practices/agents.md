# Bound agent work and review calls

## Problem

A model can request repeated lookups or select an operation with external effects. A short wait in the caller leaves the task running.

## Recommendation

Limit the task's work and the available tools. Require approval before executing operations that need a separate decision. Check the requested arguments against the original request and caller identity.

## Rationale

[Task limits](../modules/agents/task.md#limits) constrain execution. A timeout passed to `wait` only limits the caller's wait. A pending approval releases execution capacity. When the task resumes, Spore checks current grants again. Each call needs its own decision.

## Example

Use the [stock lookup project](../guides/ai-agent.md) with its one-call limit. Add `"approve"` to the `shop` group's existing agent actions, and add `.setApproval("always")` before `.build()` on the task builder. Insert this after the first `await task.wait()`.

```js
if (task.status === "approvalRequired") {
    const [call] = task.approvals.find({filter: a => a.status === "pending"});
    if (call.tool === "check_stock" && call.arguments.sku === "A-17") {
        await call.approve();
    } else {
        await call.reject("Unexpected lookup");
    }
    await task.wait();
}
console.log(task.events.find().map(event => event.type));
```

This example permits one known read in a controlled test. With a matching request, inspect `approvalGranted` and `toolResult` in the [event history](../modules/agents/event.md). For a real human decision, show the authorized reviewer the request and persist the approval ID. Resolve only that pending request.

## Trade-offs

Approvals add latency. Rejecting a call returns a denial to the model, which may propose another call within budget. Remove prohibited tools altogether. For private data, review [sensitive calls](../modules/agents/tool.md#sensitive-calls) and [background extraction](../modules/agents/memory.md#background-extraction) independently.
