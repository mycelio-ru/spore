#include "spore_dsp.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* Controls are private to the test process and used between instances. */
static int mode, inits, creates, destroys;
void fixture_mode(int n) { mode = n; }
int fixture_inits(void) { return inits; }
int fixture_creates(void) { return creates; }
int fixture_destroys(void) { return destroys; }

const size_t *fixture_layout(size_t *count) {
#define LAYOUT(type) sizeof(type), _Alignof(type)
    static const size_t layout[] = {
        LAYOUT(SporeScalar), LAYOUT(SporeValue), LAYOUT(SporeParam), LAYOUT(SporeProperty),
        LAYOUT(SporeMode), LAYOUT(SporePort), LAYOUT(SporeDescriptor), LAYOUT(SporeBlockInfo),
        LAYOUT(SporeReadBlock), LAYOUT(SporeWriteBlock), LAYOUT(SporeBinding), LAYOUT(SporeInterest),
        LAYOUT(SporeHostApi), LAYOUT(SporeDspApi),
        offsetof(SporeDspApi, descriptor), offsetof(SporeDspApi, set),
        offsetof(SporeHostApi, wait), offsetof(SporeBlockInfo, lost_frames)
    };
#undef LAYOUT
    *count = sizeof(layout) / sizeof(*layout);
    return layout;
}

static const SporeValue two = {SPORE_F64, {.real = 2.0}};
static const SporeValue four = {SPORE_F64, {.real = 4.0}};
static const SporeValue yes = {SPORE_BOOL, {.boolean = 1}};
static const SporeValue allowed[] = {{SPORE_F64, {.real = 2.0}}, {SPORE_F64, {.real = 4.0}}};
static const SporeProperty params[] = {
    {.name = "label", .type = SPORE_STRING, .flags = SPORE_REQUIRED},
    {.name = "gain", .type = SPORE_F64, .minimum = &two, .maximum = &four,
     .default_value = &two, .allowed = allowed, .allowed_count = 2},
    {.name = "enabled", .type = SPORE_BOOL, .default_value = &yes}
};
static const SporeProperty variables[] = {
    {.name = "label", .type = SPORE_STRING, .flags = SPORE_READ_ONLY}
};
static const SporeMode modes[] = {
    {.format = SPORE_FMT_CS8, .layout = SPORE_LAYOUT_INTERLEAVED, .channels = 1, .sample_rate_hz = 2400000,
     .scale = SPORE_SCALE_EXACT, .zero_code = 0, .full_scale = 128},
    {.format = 9999, .layout = 987, .channels = 1}
};
static const SporePort inputs[] = {{"iq", SPORE_IQ, 1, modes, 2}};
static const SporeDescriptor descriptor = {
    .struct_size = sizeof(SporeDescriptor), .inputs = inputs, .input_count = 1,
    .params = params, .param_count = 3, .variables = variables, .variable_count = 1
};

static SporeStatus create(const SporeParam *p, uint32_t n, void **out, char *diag, size_t cap) {
    ++creates;
    *out = NULL;
    const char *label = NULL;
    double gain = 0;
    uint8_t enabled = 0;
    for (uint32_t i = 0; i < n; ++i) {
        if (!strcmp(p[i].name, "label") && p[i].value.type == SPORE_STRING) label = p[i].value.data.string;
        if (!strcmp(p[i].name, "gain") && p[i].value.type == SPORE_F64) gain = p[i].value.data.real;
        if (!strcmp(p[i].name, "enabled") && p[i].value.type == SPORE_BOOL) enabled = p[i].value.data.boolean;
    }
    if (!label || gain != 2 || enabled != 1 || !strcmp(label, "reject")) {
        snprintf(diag, cap, "fixture rejected startup values");
        return SPORE_INVALID_CONFIG;
    }
    char *copy = malloc(strlen(label) + 1);
    if (!copy) return SPORE_INTERNAL_ERROR;
    *out = strcpy(copy, label);
    return SPORE_OK;
}
static void destroy(void *state) { ++destroys; free(state); }
static SporeStatus start(void *s, const SporeHostApi *h, const SporeBinding *b, uint32_t n, char *d, size_t c) {
    (void)s; (void)h; (void)b; (void)n; (void)d; (void)c; return SPORE_OK;
}
static void stop(void *s) { (void)s; }
static SporeStatus get(void *s, const char *name, SporeValue *out, char *diag, size_t cap) {
    (void)name; (void)diag; (void)cap;
    *out = (SporeValue){SPORE_STRING, {.string = s}};
    return SPORE_OK;
}
static const SporeDspApi api = {
    .abi_version = SPORE_DSP_ABI_VERSION, .struct_size = sizeof(SporeDspApi), .descriptor = &descriptor,
    .create = create, .destroy = destroy, .start = start, .stop = stop, .get = get
};
#ifndef NO_ENTRY
const SporeDspApi *init(void) {
    ++inits;
    _Alignas(SporeDspApi) static const uint32_t short_table[] = {SPORE_DSP_ABI_VERSION, 8};
    _Alignas(SporeDspApi) static const uint32_t other_version[] = {765, 8};
    static SporeDspApi bad;
    static SporeDescriptor bad_descriptor;
    switch (mode) {
    case 0: return &api;
    case 1: return (const void *)short_table;
    case 2: return (const void *)other_version;
    case 3: return NULL;
    }
    bad = api;
    bad_descriptor = descriptor;
    bad.descriptor = &bad_descriptor;
    switch (mode) {
    case 4: bad.destroy = NULL; break;
    case 5: bad_descriptor.inputs = NULL; break;
    case 6: bad_descriptor.outputs = inputs; bad_descriptor.output_count = 1; break;
    case 7: bad_descriptor.struct_size = 4; break;
    case 8: bad.get = NULL; break;
    }
    return &bad;
}
#endif
