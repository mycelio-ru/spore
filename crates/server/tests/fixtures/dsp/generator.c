#include "spore_dsp.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* JS drives this finite source one sample at a time for deterministic tests. */
static const SporeMode pcm = {
    .format = SPORE_FMT_F32, .channels = 1, .sample_rate_hz = 48000, .layout = SPORE_LAYOUT_INTERLEAVED
};
static const SporePort output = {"pcm", SPORE_PCM, 1, &pcm, 1};
static const SporeProperty variables[] = {
    {.name = "emit", .type = SPORE_F64, .flags = SPORE_WRITE_ONLY},
    {.name = "finish", .type = SPORE_BOOL, .flags = SPORE_WRITE_ONLY},
    {.name = "fail", .type = SPORE_BOOL, .flags = SPORE_WRITE_ONLY},
    {.name = "reject_start", .type = SPORE_BOOL, .flags = SPORE_WRITE_ONLY}
};
static const SporeDescriptor descriptor = {
    .struct_size = sizeof(SporeDescriptor), .outputs = &output, .output_count = 1,
    .variables = variables, .variable_count = sizeof variables / sizeof variables[0]
};

typedef struct {
    const SporeHostApi *host;
    const SporeBinding *binding;
    uint64_t position;
    int reject_start;
} Source;

static SporeStatus create(const SporeParam *params, uint32_t count, void **out, char *diag, size_t cap) {
    (void)params; (void)count; (void)diag; (void)cap;
    *out = calloc(1, sizeof(Source));
    return *out ? SPORE_OK : SPORE_INTERNAL_ERROR;
}

static SporeStatus start(void *ctx, const SporeHostApi *host, const SporeBinding *ports,
                         uint32_t count, char *diag, size_t cap) {
    Source *source = ctx;
    if (source->reject_start) {
        snprintf(diag, cap, "fixture start rejected");
        return SPORE_INVALID_CONFIG;
    }
    if (count != 1) return SPORE_INVALID_CONFIG;
    source->host = host;
    source->binding = ports;
    return SPORE_OK;
}

static void stop(void *ctx) {
    ((Source *)ctx)->host = NULL;
}

static SporeStatus wait_for(Source *source, uint32_t event) {
    SporeInterest interest = {source->binding->port, event};
    uint32_t index;
    return source->host->wait(source->host->context, &interest, 1, &index);
}

static SporeStatus set(void *ctx, const char *name, const SporeValue *value, char *diag, size_t cap) {
    Source *source = ctx;
    const SporeHostApi *host = source->host;
    if (!strcmp(name, "reject_start")) {
        source->reject_start = value->data.boolean;
        return SPORE_OK;
    }
    if (!host) {
        snprintf(diag, cap, "source is idle");
        return SPORE_INVALID_CONFIG;
    }
    void *port = source->binding->port;
    if (!strcmp(name, "finish")) return host->close_output(host->context, port);
    if (!strcmp(name, "fail")) {
        host->fail(host->context, "source fixture failed");
        return SPORE_OK;
    }

    SporeWriteBlock block;
    SporeStatus status;
    while ((status = host->acquire(host->context, port, 1, &block)) == SPORE_WOULD_BLOCK) {
        status = wait_for(source, SPORE_WAIT_BUFFER);
        if (status != SPORE_OK) return status;
    }
    if (status != SPORE_OK) return status;

    *(float *)block.data = (float)value->data.real;
    SporeBlockInfo info = {.mode = source->binding->mode, .frames = 1, .position = source->position};
    while ((status = host->publish(host->context, port, block.token, &info)) == SPORE_WOULD_BLOCK) {
        status = wait_for(source, SPORE_WAIT_WRITE);
        if (status != SPORE_OK) break;
    }
    if (status == SPORE_OK) {
        ++source->position;
    } else {
        host->release(host->context, block.token);
    }
    return status;
}

static const SporeDspApi api = {
    .abi_version = SPORE_DSP_ABI_VERSION, .struct_size = sizeof(SporeDspApi), .descriptor = &descriptor,
    .create = create, .start = start, .stop = stop, .destroy = free, .set = set
};
const SporeDspApi *init(void) { return &api; }
