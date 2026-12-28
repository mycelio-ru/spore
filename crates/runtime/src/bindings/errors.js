(channel => {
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
                         AccessDeniedError]) {
        Object.defineProperty(globalThis, value.name, {value});
    }
    if (channel) Object.defineProperty(globalThis, "ChannelClosedError", {value: ChannelClosedError});
})
