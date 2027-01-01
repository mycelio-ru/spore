# Grant access by operation

## Problem

A worker that only reads jobs can also send to or close the queue. A shared module can expose more APIs than an individual group needs.

## Recommendation

Set an explicit module capability list. Narrow it for groups as needed. Use strict access and grant only the actions each caller performs. Keep service credentials in the deployment environment and out of JS logs and sample files.

## Rationale

[Capabilities](../modules/index.md#capabilities) determine which globals exist. A [resource grant](../modules/runtime/access.md) authorizes an action on a particular ID. Publication determines whether a channel can be opened from JS. Each check answers a different question.

## Example

Use the [reader role example](../modules/runtime/access.md#configuration). Insert this table immediately after `entrypoint` and keep the original `recv` grant.

```toml
[module.js]
capabilities = ["channel", "console"]
```

Run the access check and verify `Can send false`. Add `access.require("channel:jobs", "send")` after the log in the test copy. Expect `ACCESS_DENIED` or the corresponding `AccessDeniedError` in the failure. No job needs to be sent.

## Trade-offs

A narrow policy needs updates as the application grows. Use `permissive` with auditing to discover missing grants during a controlled migration. It still allows ordinary operations. Repeat negative checks under `strict` before relying on enforcement. Review the [permissions of running instance tools](../modules/agents/tool.md#running-instance) separately.
