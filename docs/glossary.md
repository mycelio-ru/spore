# Glossary

Use these definitions when reading a Spore configuration alongside JavaScript code.

| Term | Meaning |
|---|---|
| [Built-in API](modules/index.md) | Objects and functions the runtime makes available to JavaScript, such as `Channel` and `Instance`. |
| [Capability](modules/index.md#capabilities) | A choice of which built-in APIs a JavaScript context can use. |
| [Channel](modules/messaging/channel.md) | A named queue or direct handoff for values of one type. |
| [Engine](engine.md) | The mechanisms Spore uses to load code, schedule work, and run JavaScript. |
| [Instance](modules/runtime/instance.md) | One run of a module with its own ID and JavaScript context. A restart gets a new ID. |
| [Instance group](modules/runtime/instance.md#configuration) | A single `[[instance]]` declaration. Its `id` identifies the group across runs. |
| [Message](modules/messaging/message.md) | A collection of named resource fields that travels as one channel item. |
| [Module](modules/runtime/instance.md#configuration) | Application code registered with `[[module]]`. Its entry point is a JavaScript file. |
| [Permission](modules/runtime/access.md) | Authorization for an action on a resource, such as receiving from the `jobs` channel. |
| [Pipe](modules/messaging/pipe.md) | A route that forwards items from one channel to one or more destinations. |
| [Runtime](modules/runtime/index.md) | The part of Spore that manages running instances and their access to resources. |
| [Worker thread](engine.md#scheduling) | An operating system thread that can run several instances in turn. |

## API status

**Experimental** marks behavior that may change as the feature evolves. **Stable** marks a feature designated for regular use. **Deprecated** means you should plan to migrate to the documented replacement. A label on a method applies to that method alone. An unlabeled feature has no declared status.
