# Storage

A [volume](volume.md) gives a module access to a directory. A [database](database.md) gives it a session with an external SurrealDB server. Each has a name in TOML so the same module can run with different directories or endpoints.

In [file processing](../../guides/file-processing.md), a worker reads a batch of jobs, filters the records and replaces a report. A file suits this task because the next reader wants the entire report. If several workers need to look up or change individual jobs, give each job a [record ID](database-value.md) and work on those records independently.

| Task | Read |
|---|---|
| Name a directory, restrict writes or find files recursively | [Volume](volume.md) |
| Read UTF-8, inspect part of a file or publish a complete replacement | [File](file.md) |
| Query records, open transactions or subscribe to changes | [Database](database.md) |
| Preserve record IDs, ranges, exact types and numeric vectors | [DatabaseValue](database-value.md) |

Use [access grants](../runtime/access.md) to separate readers and writers. The [runtime database](../../config.md#runtime-database) is reserved for Spore's own state. Applications use separate named connections.
