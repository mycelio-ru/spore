export function echo(args, ctx) {
    if (args.value === "fail") throw Error("private diagnostic");
    if (!ctx.callId || ctx.callId === "forged" || ctx.taskId || ctx.emit || ctx.readArtifact)
        throw Error("invalid context");
    return args;
}
