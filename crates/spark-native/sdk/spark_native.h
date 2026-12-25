/* Native modules of a Spark game, in C or C++ (interface version 1).
 *
 *     #include "spark_native.h"
 *
 *     static void add(spark_call *call, const spark_value *args, uint32_t count, void *user) {
 *         spark->give_number(call, args[0].as.number + args[1].as.number);
 *     }
 *
 *     SPARK_MODULE(module) {
 *         spark->add(module, "add", "nn", add, 0);
 *     }
 *
 * In a script: `local math2 = native.load("name")  print(math2.add(2, 3))`.
 *
 * Rules: functions run on the thread of the game and finish before the script goes on. Threads of your own may only
 * use `spark->log`. Text and buffers belong to the call: copy what has to outlive it. A C++ exception must not leave a
 * function; report a mistake with `spark->fail`. */
#ifndef SPARK_NATIVE_H
#define SPARK_NATIVE_H

#include <stddef.h>
#include <stdint.h>

#define SPARK_NATIVE_VERSION 1

#ifdef __cplusplus
extern "C" {
#endif

typedef struct spark_call spark_call;
typedef struct spark_module spark_module;

enum { SPARK_NIL, SPARK_BOOL, SPARK_NUMBER, SPARK_VECTOR, SPARK_TEXT, SPARK_BUFFER, SPARK_OBJECT, SPARK_FUNCTION };

/* An argument or a result. */
typedef struct spark_value {
    uint32_t type;
    uint32_t reserved;
    union {
        uint32_t boolean;
        double number;
        float vector[3];
        /* UTF-8, not zero terminated */
        struct { const char *data; size_t size; } text;
        /* a `buffer` of the script; what you write into an argument is there for the script afterwards */
        struct { uint8_t *data; size_t size; } buffer;
        uint64_t object;
        uint32_t function;
    } as;
} spark_value;

/* Relative to the parent of the object, like `obj.position`; rotation is a quaternion x, y, z, w. */
typedef struct spark_transform {
    float position[3];
    float rotation[4];
    float scale[3];
} spark_transform;

typedef struct spark_hit {
    uint64_t object;
    float point[3];
    float normal[3];
    float distance;
} spark_hit;

typedef void (*spark_function)(spark_call *call, const spark_value *args, uint32_t count, void *user);

/* What the engine does for a module. New versions only add to the end. */
typedef struct spark_host {
    uint32_t version;
    uint32_t size;
    /* A function of the module. `args` says what it takes, a letter each: b boolean, n number, v vector, s text,
     * d buffer, o object, f function, ? anything; after `|` they may be missing (SPARK_NIL). Calls with anything else
     * are an error in the script and never reach the function. Only while the module starts. */
    void (*add)(spark_module *module, const char *name, const char *args, spark_function function, void *user);
    /* level: 0 info, 1 warning, 2 error. From any thread. */
    void (*log)(int32_t level, const char *text);
    /* The results, one by one. Data is copied. */
    void (*give)(spark_call *call, const spark_value *value);
    void (*give_number)(spark_call *call, double value);
    void (*give_text)(spark_call *call, const char *data, size_t size);
    /* A new buffer for the script; fill `size` bytes at the returned address before the next call of the engine. */
    uint8_t *(*give_buffer)(spark_call *call, size_t size);
    /* The call ends as an error in the script. Return right after it. */
    void (*fail)(spark_call *call, const char *message);
    /* Calls a function that is an argument of this call. 0 = it failed, and so does this call. `result` (may be null) is
     * its first result and lives until this call ends. */
    int32_t (*invoke)(spark_call *call, uint32_t function, const spark_value *args, uint32_t count, spark_value *result);
    /* 0 = the object is gone. */
    int32_t (*get_transform)(spark_call *call, uint64_t object, spark_transform *out);
    int32_t (*set_transform)(spark_call *call, uint64_t object, const spark_transform *transform);
    /* 0 = nothing was hit. */
    int32_t (*raycast)(spark_call *call, const float origin[3], const float direction[3], float distance, spark_hit *out);
    /* Seconds since the start of the game, as `time.elapsed`. */
    double (*time)(spark_call *call);
} spark_host;

#if defined(_WIN32)
#define SPARK_EXPORT __declspec(dllexport)
#else
#define SPARK_EXPORT __attribute__((visibility("default")))
#endif

#ifdef __cplusplus
}
#define SPARK_EXTERN extern "C"
#else
#define SPARK_EXTERN
#endif

/* The start of a module, in one file of it. It runs again when the game starts again; memory of the module stays.
 * Other files say `extern const spark_host *spark;`. */
#define SPARK_MODULE(module)                                                                                           \
    const spark_host *spark;                                                                                           \
    static void spark_start_(spark_module *module);                                                                    \
    SPARK_EXTERN SPARK_EXPORT uint32_t spark_native_start(const spark_host *host, spark_module *module);               \
    SPARK_EXTERN SPARK_EXPORT uint32_t spark_native_start(const spark_host *host, spark_module *module) {              \
        if (host->version < SPARK_NATIVE_VERSION) return SPARK_NATIVE_VERSION;                                         \
        spark = host;                                                                                                  \
        spark_start_(module);                                                                                          \
        return 0;                                                                                                      \
    }                                                                                                                  \
    static void spark_start_(spark_module *module)

#endif
