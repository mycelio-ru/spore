#include "spore_dsp.h"
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const SporeMode iq = {.format=SPORE_FMT_CS8, .layout=SPORE_LAYOUT_INTERLEAVED, .channels=1};
static const SporeMode pcm = {.format=SPORE_FMT_F32, .layout=SPORE_LAYOUT_INTERLEAVED, .channels=1};
static const SporePort inputs[] = {{"iq", SPORE_IQ, 1, &iq, 1}};
static const SporePort outputs[] = {{"pcm", SPORE_PCM, 1, &pcm, 1}, {"tap", SPORE_PCM, 0, &pcm, 1}};
static const SporeProperty vars[] = {
    {.name="waiting", .type=SPORE_I64, .flags=SPORE_READ_ONLY},
    {.name="input_address", .type=SPORE_I64, .flags=SPORE_READ_ONLY},
    {.name="output_address", .type=SPORE_I64, .flags=SPORE_READ_ONLY},
};
static const SporeDescriptor descriptor = {
    .struct_size=sizeof(SporeDescriptor), .inputs=inputs, .input_count=1,
    .outputs=outputs, .output_count=2, .variables=vars, .variable_count=3,
};

typedef struct {
    const SporeHostApi *api;
    const SporeBinding *input, *output, *tap;
    pthread_t thread;
    atomic_int waiting;
    atomic_uintptr_t input_address, output_address;
} Worker;

static SporeStatus wait_for(Worker *w, const SporeBinding *port, uint32_t events) {
    SporeInterest interest = {port->port, events};
    uint32_t index = 99;
    atomic_store(&w->waiting, events);
    SporeStatus status = w->api->wait(w->api->context, &interest, 1, &index);
    atomic_store(&w->waiting, 0);
    return status == SPORE_OK && index != 0 ? SPORE_INTERNAL_ERROR : status;
}

static SporeStatus emit(Worker *w, const SporeBinding *port, const SporeReadBlock *in) {
    const SporeHostApi *h = w->api;
    SporeWriteBlock out;
    SporeBlockInfo info = {.mode=port->mode, .frames=1};
    if (in) {
        info.position = in->info.position;
        info.frames = in->info.frames;
        info.flags = in->info.flags & ~SPORE_HAS_CENTER_HZ;
        info.time_ns = in->info.time_ns;
        info.lost_frames = in->info.lost_frames;
    }
    SporeStatus s;
    while ((s = h->acquire(h->context, port->port, info.frames, &out)) == SPORE_WOULD_BLOCK) {
        if ((s = wait_for(w, port, SPORE_WAIT_BUFFER)) != SPORE_OK) return s;
    }
    if (s != SPORE_OK) return s;
    if (port == w->tap) {
        SporeBlockInfo bad = info;
        bad.mode.format = SPORE_FMT_S16;
        if (h->publish(h->context, w->output->port, out.token, &info) != SPORE_INVALID_CONFIG ||
            h->publish(h->context, port->port, out.token, &bad) != SPORE_INCOMPATIBLE_FORMAT) {
            h->release(h->context, out.token);
            return SPORE_INTERNAL_ERROR;
        }
    }
    if (in) atomic_store(&w->output_address, (uintptr_t)out.data);
    for (uint64_t i = 0; i < info.frames; ++i) {
        ((float *)out.data)[i] = in ? ((const int8_t *)in->data)[2*i] / 128.0f : 1.0f;
    }
    while ((s = h->publish(h->context, port->port, out.token, &info)) == SPORE_WOULD_BLOCK) {
        if ((s = wait_for(w, port, SPORE_WAIT_WRITE)) != SPORE_OK) break;
    }
    if (s != SPORE_OK) h->release(h->context, out.token);
    return s;
}

static void *run(void *arg) {
    Worker *w = arg;
    const SporeHostApi *h = w->api;
    SporeStatus s = SPORE_OK;
    if (w->tap) {
        SporeInterest interests[] = {{w->input->port, SPORE_WAIT_READ}, {w->tap->port, SPORE_WAIT_BUFFER}};
        uint32_t index = 0;
        s = h->wait(h->context, interests, 2, &index);
        if (s == SPORE_OK && index != 1) s = SPORE_INTERNAL_ERROR;
        if (s == SPORE_OK) s = emit(w, w->tap, NULL);
        if (s == SPORE_OK) s = h->close_output(h->context, w->tap->port);
    }
    while (s == SPORE_OK) {
        SporeReadBlock in;
        s = h->read(h->context, w->input->port, &in);
        if (s == SPORE_EOF) {
            h->close_output(h->context, w->output->port);
            break;
        }
        if (s == SPORE_WOULD_BLOCK) {
            s = wait_for(w, w->input, SPORE_WAIT_READ);
            continue;
        }
        if (s == SPORE_OK) {
            atomic_store(&w->input_address, (uintptr_t)in.data);
            s = emit(w, w->output, &in);
            h->release(h->context, in.token);
        }
    }
    if (s != SPORE_CANCELLED && s != SPORE_EOF && s != SPORE_OK) {
        char diagnostic[80];
        snprintf(diagnostic, sizeof diagnostic, "sample worker status %u", s);
        h->fail(h->context, diagnostic);
    }
    return NULL;
}

static SporeStatus create(const SporeParam *p, uint32_t n, void **out, char *d, size_t c) {
    (void)p; (void)n; (void)d; (void)c;
    Worker *w = calloc(1, sizeof *w);
    if (!w) return SPORE_INTERNAL_ERROR;
    atomic_init(&w->waiting, 0);
    atomic_init(&w->input_address, 0);
    atomic_init(&w->output_address, 0);
    *out = w;
    return SPORE_OK;
}
static SporeStatus start(void *instance, const SporeHostApi *host, const SporeBinding *b,
                         uint32_t n, char *d, size_t cap) {
    Worker *w = instance;
    w->api = host;
    w->tap = NULL;
    for (uint32_t i=0; i<n; ++i) {
        if (!strcmp(b[i].name,"iq")) w->input = &b[i];
        if (!strcmp(b[i].name,"pcm")) w->output = &b[i];
        if (!strcmp(b[i].name,"tap")) w->tap = &b[i];
    }
    if (pthread_create(&w->thread, NULL, run, w)) {
        snprintf(d, cap, "pthread_create failed");
        return SPORE_INTERNAL_ERROR;
    }
    return SPORE_OK;
}
static void stop(void *instance) { pthread_join(((Worker *)instance)->thread, NULL); }
static SporeStatus get(void *instance, const char *name, SporeValue *out, char *d, size_t c) {
    (void)d; (void)c;
    Worker *w = instance;
    int64_t result;
    if (!strcmp(name, "input_address")) result = (intptr_t)atomic_load(&w->input_address);
    else if (!strcmp(name, "output_address")) result = (intptr_t)atomic_load(&w->output_address);
    else result = atomic_load(&w->waiting);
    *out = (SporeValue){SPORE_I64, {.integer=result}};
    return SPORE_OK;
}
static const SporeDspApi api = {
    .abi_version=SPORE_DSP_ABI_VERSION, .struct_size=sizeof(SporeDspApi), .descriptor=&descriptor,
    .create=create, .start=start, .stop=stop, .destroy=free, .get=get,
};
const SporeDspApi *init(void) { return &api; }
