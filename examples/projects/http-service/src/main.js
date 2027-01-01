export function echo(request) {
    return { json: { label: request.params.label, value: request.json() } };
}
