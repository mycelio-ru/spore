#ifndef SPORE_DSP_H
#define SPORE_DSP_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

/* Native C layout and byte order, IEEE binary32/64, platform C calling convention.
 * All strings are NUL-terminated UTF-8. Arrays are contiguous; a zero count
 * allows a NULL pointer. No exception or panic may cross an ABI call. */
#define SPORE_DSP_ABI_VERSION 1u
typedef uint32_t SporeStatus;
#define SPORE_OK 0
#define SPORE_WOULD_BLOCK 1
#define SPORE_EOF 2
#define SPORE_CANCELLED 3
#define SPORE_INVALID_CONFIG 4
#define SPORE_INCOMPATIBLE_FORMAT 5
#define SPORE_INTERNAL_ERROR 6

#define SPORE_BOOL 1u
#define SPORE_I64 2u
#define SPORE_F64 3u
#define SPORE_STRING 4u
typedef union SporeScalar {
    uint8_t boolean; /* Exactly 0 or 1. */
    int64_t integer;
    double real; /* Finite. */
    const char *string;
} SporeScalar;
typedef struct SporeValue { uint32_t type; SporeScalar data; } SporeValue;
typedef struct SporeParam { const char *name; SporeValue value; } SporeParam;

#define SPORE_READ_ONLY 1u
#define SPORE_WRITE_ONLY 2u
#define SPORE_READ_WRITE 3u
#define SPORE_REQUIRED 4u
typedef struct SporeProperty {
    const char *name, *unit, *description; /* unit and description may be NULL. */
    uint32_t type, flags; /* Params: 0 or REQUIRED; variables: one access mode. */
    const SporeValue *minimum, *maximum; /* Optional inclusive numeric bounds. */
    const SporeValue *default_value; /* Optional parameters only. */
    const SporeValue *allowed; /* Empty list permits any value within bounds. */
    uint32_t allowed_count;
} SporeProperty;

#define SPORE_IQ 1u
#define SPORE_PCM 2u
#define SPORE_EVENT 3u
/* Contiguous interleaved frames, native byte order, no padding. CS8, CU8, CS16
 * and CF32 store (I,Q) pairs of int8_t, uint8_t, int16_t and binary32.
 * F32 and S16 store one real binary32 or int16_t per channel per frame. */
#define SPORE_FMT_CS8 1u
#define SPORE_FMT_CU8 2u
#define SPORE_FMT_CS16 3u
#define SPORE_FMT_CF32 4u
#define SPORE_FMT_F32 5u
#define SPORE_FMT_S16 6u
#define SPORE_LAYOUT_INTERLEAVED 1u /* One complete element for each channel in frame order. */
#define SPORE_SCALE_ANY 0u
#define SPORE_SCALE_KNOWN 1u
#define SPORE_SCALE_EXACT 2u
typedef struct SporeMode {
    uint32_t format, channels; /* One mode is one allowed combination. */
    double sample_rate_hz; /* In descriptors only, 0 channels or Hz means any. */
    uint32_t layout, scale;
    double zero_code, full_scale; /* EXACT: (value - zero_code) / full_scale. */
} SporeMode;
typedef struct SporePort {
    const char *name;
    uint32_t kind, required; /* required is 0 or 1. */
    const SporeMode *modes; /* IQ/PCM: at least one mode. Events: empty list. */
    uint32_t mode_count;
} SporePort;
typedef struct SporeDescriptor {
    uint32_t struct_size; /* sizeof(SporeDescriptor) */
    const SporePort *inputs;
    uint32_t input_count;
    const SporePort *outputs;
    uint32_t output_count;
    const SporeProperty *params;
    uint32_t param_count;
    const SporeProperty *variables;
    uint32_t variable_count;
} SporeDescriptor;

#define SPORE_HAS_CENTER_HZ 1u
#define SPORE_HAS_TIME_NS 2u
#define SPORE_DISCONTINUITY 4u
#define SPORE_HAS_LOST_FRAMES 8u
typedef struct SporeBlockInfo {
    SporeMode mode; /* Actual IQ/PCM mode, scale ANY (unknown) or EXACT; zeroed for events. */
    uint64_t generation, position, frames; /* Frames per channel, events use bytes. */
    uint32_t flags;
    double center_hz; /* Optional and only valid for IQ. */
    int64_t time_ns;
    uint64_t lost_frames;
} SporeBlockInfo;
typedef struct SporeReadBlock { void *token; const void *data; SporeBlockInfo info; } SporeReadBlock;
typedef struct SporeWriteBlock { void *token, *data; uint64_t capacity_frames; } SporeWriteBlock;
#define SPORE_INPUT 1u
#define SPORE_OUTPUT 2u
typedef struct SporeBinding {
    const char *name;
    uint32_t direction;
    void *port;
    SporeMode mode;
} SporeBinding;
#define SPORE_WAIT_READ 1u
#define SPORE_WAIT_WRITE 2u
#define SPORE_WAIT_BUFFER 4u
typedef struct SporeInterest { void *port; uint32_t events; } SporeInterest;

/* Each function receives host.context first. All may be called by plugin workers
 * between start and the return of stop. read/acquire/publish are nonblocking.
 * A successful read/acquire gives one token; sample pointers remain valid until
 * release or successful publish. acquire provides aligned, initialized storage;
 * the producer overwrites all published frames (the pool can reuse old samples).
 * Only the token owner writes the buffer. Do not access its samples concurrently
 * with publish/release. publish assigns generation and optional I/Q center from
 * the output binding; a supplied center must agree with the bound generation.
 * On any failed publish the caller retains the
 * token. wait wakes on readiness or cancellation and reports one array index.
 * Events within one interest are alternatives. A closed port is ready; retry
 * the operation to obtain EOF (after draining input) or its terminal status.
 * close_output follows the final publish. fail copies its diagnostic during the
 * call and never joins the reporting worker. Port operations return status codes;
 * output arguments are valid only on success. No host call retains stack pointers.
 * The bound port and context are host-owned and live through stop. */
typedef struct SporeHostApi {
    uint32_t abi_version, struct_size;
    void *context;
    SporeStatus (*read)(void *, void *port, SporeReadBlock *out);
    SporeStatus (*acquire)(void *, void *port, uint64_t min_frames, SporeWriteBlock *out);
    SporeStatus (*publish)(void *, void *port, void *token, const SporeBlockInfo *);
    void (*release)(void *, void *token);
    SporeStatus (*wait)(void *, const SporeInterest *, uint32_t count, uint32_t *ready_index);
    SporeStatus (*close_output)(void *, void *port);
    void (*fail)(void *, const char *diagnostic);
    /* Optional trailing v1 extension. A sink calls complete after draining its
     * final input and finishing its work; a producer may use it to close all outputs.
     * Check struct_size before reading this member on older hosts. */
    void (*complete)(void *);
} SporeHostApi;

/* init, its table, descriptor, arrays and descriptor strings are immutable,
 * library-owned, valid until unload. Read the first 8 bytes of each API table
 * before accessing the rest. V1 array element layouts are fixed. Extensions
 * may append fields to API tables, never to V1 array elements.
 * Host serializes control calls per instance. create takes borrowed params
 * (NULL,0 for empty), sets *out only on success, cleans up on failure.
 * Optional parameters without a supplied value or default are omitted.
 * create/destroy/start/stop are mandatory; get/set are required when a declared
 * variable grants the corresponding access. The caller passes valid output
 * pointers and a non-NULL diagnostic buffer whenever cap > 0.
 * A diagnostic belongs to the caller; on error write a NUL-terminated message
 * within cap if cap > 0. No function retains that buffer. get string results
 * remain valid until the next control call for that instance; set input is borrowed.
 * start receives host and bindings valid through stop. A failed start must join
 * its workers and release tokens before returning. stop joins all workers and
 * releases outstanding tokens. destroy accepts created or stopped instances. */
typedef struct SporeDspApi {
    uint32_t abi_version, struct_size;
    const SporeDescriptor *descriptor;
    SporeStatus (*create)(const SporeParam *, uint32_t count, void **out, char *diag, size_t cap);
    void (*destroy)(void *instance);
    SporeStatus (*start)(void *, const SporeHostApi *, const SporeBinding *, uint32_t count, char *diag, size_t cap);
    void (*stop)(void *);
    SporeStatus (*get)(void *, const char *name, SporeValue *out, char *diag, size_t cap);
    SporeStatus (*set)(void *, const char *name, const SporeValue *, char *diag, size_t cap);
} SporeDspApi;

const SporeDspApi *init(void);
#ifdef __cplusplus
}
#endif
#endif
