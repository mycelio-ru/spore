#include "spore_dsp.h"
#include <stdlib.h>
#include <string.h>

static const SporeMode pcm = {
    .format = SPORE_FMT_F32, .layout = SPORE_LAYOUT_INTERLEAVED, .channels = 1, .sample_rate_hz = 48000
};
static const SporePort input = {"pcm", SPORE_PCM, 1, &pcm, 1};
static const SporeProperty variables[] = {
    {.name = "fail", .type = SPORE_BOOL, .flags = SPORE_WRITE_ONLY},
    {.name = "drain", .type = SPORE_BOOL, .flags = SPORE_WRITE_ONLY}
};
static const SporeDescriptor descriptor = {
    .struct_size = sizeof(SporeDescriptor), .inputs = &input, .input_count = 1,
    .variables = variables, .variable_count = sizeof variables / sizeof variables[0]
};

typedef struct {
    const SporeHostApi *host;
    void *port;
} Sink;

static SporeStatus create(const SporeParam *params, uint32_t count, void **out, char *diag, size_t cap) {
    (void)params; (void)count; (void)diag; (void)cap;
    *out = calloc(1, sizeof(Sink));
    return *out ? SPORE_OK : SPORE_INTERNAL_ERROR;
}

static SporeStatus start(void *ctx, const SporeHostApi *host, const SporeBinding *ports,
                         uint32_t count, char *diag, size_t cap) {
    (void)diag; (void)cap;
    if (count != 1 || host->struct_size < sizeof *host || !host->complete) return SPORE_INVALID_CONFIG;
    Sink *sink = ctx;
    sink->host = host;
    sink->port = ports->port;
    return SPORE_OK;
}

static void stop(void *ctx) {
    ((Sink *)ctx)->host = NULL;
}

static SporeStatus set(void *ctx, const char *name, const SporeValue *value, char *diag, size_t cap) {
    (void)value; (void)diag; (void)cap;
    Sink *sink = ctx;
    const SporeHostApi *host = sink->host;
    if (!host) return SPORE_INVALID_CONFIG;
    if (!strcmp(name, "fail")) {
        host->fail(host->context, "sink disconnected");
        return SPORE_OK;
    }

    SporeInterest interest = {sink->port, SPORE_WAIT_READ};
    uint32_t index;
    for (;;) {
        SporeReadBlock block;
        SporeStatus status = host->read(host->context, sink->port, &block);
        if (status == SPORE_OK) {
            host->release(host->context, block.token);
            continue;
        }
        if (status == SPORE_EOF) {
            host->complete(host->context);
            return SPORE_OK;
        }
        if (status != SPORE_WOULD_BLOCK) return status;
        status = host->wait(host->context, &interest, 1, &index);
        if (status != SPORE_OK) return status;
    }
}

static const SporeDspApi api = {
    .abi_version = SPORE_DSP_ABI_VERSION, .struct_size = sizeof(SporeDspApi), .descriptor = &descriptor,
    .create = create, .destroy = free, .start = start, .stop = stop, .set = set
};
const SporeDspApi *init(void) { return &api; }
