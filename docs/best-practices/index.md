# Design recommendations

Start with the behavior you want to change. Each page gives a small experiment you can run in a copy of an [example project](../../examples/projects/). Stop the server with Ctrl+C after each check.

## Organize an application

- [Which files belong in a module, and where should data go?](project-structure.md)
- [How can I reuse one configuration across environments?](configuration.md)
- [How do I limit access to one resource?](security.md)

## Coordinate work

- [Will increasing the number of instances help?](concurrency.md)
- [What should happen when a consumer falls behind?](messaging.md)
- [Which operation owns a buffer or closes a resource?](resource-management.md)
- [When is it safe to retry a failed operation?](error-handling.md)

## Verify behavior

- [How do I locate a bottleneck?](performance.md)
- [How do I bound model work and review tool calls?](agents.md)
- [How do I know the current run produced the expected result?](testing.md)

For a running service, see [operations](../operations/index.md). For exact settings, use the [configuration map](../config.md#declaration-map).
