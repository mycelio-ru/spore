((channel, classes) => {
    class SporeError extends Error {
        constructor(message, options) {
            super(message, options);
            this.name = new.target.name;
        }
    }
    class ModelError extends SporeError {}
    class ToolError extends SporeError {}
    class AgentError extends SporeError {}
    class TimeoutError extends SporeError {}
    class MemoryError extends SporeError {}
    class DatabaseError extends SporeError {}
    class JsError extends SporeError {}
    class A2AError extends AgentError {}
    class ArtifactError extends AgentError {}
    class RecoveryError extends AgentError {}
    class AccessDeniedError extends SporeError {
        constructor() { super("Access denied"); }
    }
    class ChannelClosedError extends SporeError {
        constructor(channelId, channelType, operation, generation) {
            const action = operation === "send" ? "write to" : "read from";
            super("Cannot " + action + " closed channel '" + channelId + "' (" + channelType + ")");
            this.channelId = channelId;
            this.channelType = channelType;
            this.operation = operation;
            this.generation = generation;
        }
    }
    for (const value of [SporeError, ModelError, ToolError, AgentError, TimeoutError,
                         MemoryError, DatabaseError, JsError, A2AError, ArtifactError,
                         RecoveryError, AccessDeniedError]) {
        Object.defineProperty(globalThis, value.name, {value});
    }
    if (channel) Object.defineProperty(globalThis, "ChannelClosedError", {value: ChannelClosedError});
    function subclass(name, Parent) {
        class Concrete extends Parent {}
        Object.defineProperty(Concrete, "name", {value: name});
        return Concrete;
    }
    // Most contexts use only a few of the registered subclasses.
    for (const [name, base] of Object.entries(classes)) {
        const Parent = globalThis[base];
        let constructor;
        function get() {
            if (!constructor) constructor = subclass(name, Parent);
            return constructor;
        }
        Object.defineProperty(globalThis, name, {get});
    }
})
