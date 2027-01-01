# Glossary

Use these definitions when reading a Spore configuration alongside JavaScript code.

| Term | Meaning |
|---|---|
| [Agent](modules/agents/agent.md) | A named or temporary executor that uses a model and permitted tools to work on tasks. |
| [Artifact](modules/agents/artifact.md) | A named, versioned file or result in an agent conversation. |
| [Built-in API](modules/index.md) | Objects and functions the runtime makes available to JavaScript, such as `Channel` and `Instance`. |
| [Bytes](modules/data/bytes.md) | An immutable buffer that can travel through a channel or carry a JSON payload. |
| [Capability](modules/index.md#capabilities) | A choice of which built-in APIs a JavaScript context can use. |
| [Channel](modules/messaging/channel.md) | A named queue or direct handoff for values of one type. |
| [Context](modules/agents/context.md) | A conversation that groups turns and sets their admission order. |
| [Database session](modules/storage/database.md#sessions) | Connection state such as the active database, authorization and session variables. Named handles can share it across instances. |
| [Engine](engine.md) | The mechanisms Spore uses to load code, schedule work, and run JavaScript. |
| [Event](modules/agents/event.md) | A record of a task transition, message or operation. |
| [HTTP endpoint](modules/network/http-server.md#configuration) | A method and path pattern mapped to an exported handler. |
| [Image](modules/media/image.md) | An immutable frame with red, green and blue components stored as eight-bit values. |
| [Instance](modules/runtime/instance.md) | One run of a module with its own ID and JavaScript context. A restart gets a new ID. |
| [Instance group](modules/runtime/instance.md#configuration) | A single `[[instance]]` declaration. Its `id` identifies the group across runs. |
| [Memory](modules/agents/memory.md) | A collection of scoped facts that an agent or application can retrieve and revise. |
| [Message](modules/messaging/message.md) | A collection of named resource fields that travels as one channel item. |
| [Model](modules/inference/model.md) | A named inference resource that runs a local graph or uses an external service for chat or embeddings. |
| [Module](modules/runtime/instance.md#configuration) | Application code registered with `[[module]]`. Its entry point is a JavaScript file. |
| [Permission](modules/runtime/access.md) | Authorization for an action on a resource, such as receiving from the `jobs` channel. |
| [Pipe](modules/messaging/pipe.md) | A route that forwards items from one channel to one or more destinations. |
| [Runtime](modules/runtime/index.md) | The part of Spore that manages running instances and their access to resources. |
| [Signal graph](modules/signal/graph.md) | A set of port bindings that lets Spore start and stop connected devices and processors together. |
| [Stream block](modules/signal/graph.md#stream-blocks) | A batch of samples with a format, position and generation. |
| [Task](modules/agents/task.md) | One request to an agent, with its own status, execution limits and event history. |
| [Tensor](modules/data/tensor.md) | An immutable numerical array with an element type and shape. |
| [Tool](modules/agents/tool.md) | A callable operation with an input schema and a handler, such as an inventory lookup. |
| [Volume](modules/storage/volume.md) | A named directory that serves as the root of application file paths. |
| [WebSocket session](modules/network/websocket.md) | An open connection that carries text and binary messages in both directions. |
| [Worker thread](engine.md#scheduling) | An operating system thread that can run several instances in turn. |

## API status

**Experimental** marks behavior that may change as the feature evolves. **Stable** marks a feature designated for regular use. **Deprecated** means you should plan to migrate to the documented replacement. A label on a method applies to that method alone. An unlabeled feature has no declared status.
