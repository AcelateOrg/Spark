/* The bridge between Spark and Wwise: a small C interface over the C++ one of the Wwise SDK.
 *
 * Spark loads the library that spark_wwise.cpp makes. It asks for the version of this interface first and calls nothing
 * else when that is not SPARK_WWISE_ABI. Results are 0 when it worked, otherwise the number of an AKRESULT.
 * Positions are those of Spark: right-handed, Y up, metres.
 */
#ifndef SPARK_WWISE_H
#define SPARK_WWISE_H

#include <stdint.h>

#ifdef _WIN32
#define SPARK_WWISE_API __declspec(dllexport)
#else
#define SPARK_WWISE_API __attribute__((visibility("default")))
#endif

#define SPARK_WWISE_ABI 1

#ifdef __cplusplus
extern "C" {
#endif

typedef struct {
    uint32_t size;        /* sizeof(spark_wwise_settings) */
    uint32_t voices;      /* most voices at once */
    const char *banks;    /* folder on the disk with the banks and streamed files, UTF-8; NULL: only from memory */
    const char *language; /* folder of the voices, like "English(US)"; NULL: none */
} spark_wwise_settings;

typedef struct {
    float position[3];
    float forward[3];
    float up[3];
} spark_wwise_place;

/* What spark_wwise_next gives. */
enum { SPARK_WWISE_ENDED = 1, SPARK_WWISE_MARKER = 2, SPARK_WWISE_BEAT = 3 };

typedef struct {
    uint32_t kind;
    uint32_t playing;
    int32_t bar;       /* counted by the bridge from the start of the event */
    int32_t beat;
    float tempo;       /* beats per minute */
    char name[64];     /* name of a marker, cut to fit, always ends with a zero */
} spark_wwise_note;

SPARK_WWISE_API uint32_t spark_wwise_abi(void);
/* Version of the SDK, like "2024.1.1.8691". */
SPARK_WWISE_API const char *spark_wwise_version(void);

SPARK_WWISE_API int32_t spark_wwise_start(const spark_wwise_settings *settings);
SPARK_WWISE_API void spark_wwise_stop(void);
/* Once per frame. */
SPARK_WWISE_API int32_t spark_wwise_update(void);
SPARK_WWISE_API int32_t spark_wwise_suspend(int32_t on);
/* 0..1 and above. */
SPARK_WWISE_API int32_t spark_wwise_volume(float volume);

/* The bytes are copied. */
SPARK_WWISE_API int32_t spark_wwise_load_bank(const void *bytes, uint32_t size, uint32_t *bank);
SPARK_WWISE_API int32_t spark_wwise_unload_bank(uint32_t bank);

/* An object has to be there before anything is done with it. */
SPARK_WWISE_API int32_t spark_wwise_add(uint64_t object, const char *name);
SPARK_WWISE_API int32_t spark_wwise_remove(uint64_t object);
SPARK_WWISE_API int32_t spark_wwise_place_object(uint64_t object, const spark_wwise_place *place);
SPARK_WWISE_API int32_t spark_wwise_listeners(const uint64_t *objects, uint32_t count);

SPARK_WWISE_API int32_t spark_wwise_post(const char *event, uint64_t object, uint32_t *playing);
SPARK_WWISE_API void spark_wwise_stop_playing(uint32_t playing, int32_t milliseconds);
SPARK_WWISE_API void spark_wwise_pause(uint32_t playing, int32_t on);
SPARK_WWISE_API int32_t spark_wwise_seek(const char *event, uint64_t object, uint32_t playing, int32_t milliseconds);
SPARK_WWISE_API int32_t spark_wwise_position(uint32_t playing, int32_t *milliseconds);

/* A game parameter: of one playing event, of an object, or of the whole game when both are 0. */
SPARK_WWISE_API int32_t spark_wwise_parameter(const char *name, float value, uint64_t object, uint32_t playing);
SPARK_WWISE_API int32_t spark_wwise_switch(const char *group, const char *name, uint64_t object);
SPARK_WWISE_API int32_t spark_wwise_state(const char *group, const char *name);

/* The oldest thing that happened; 0 when there is nothing more. */
SPARK_WWISE_API int32_t spark_wwise_next(spark_wwise_note *note);

#ifdef __cplusplus
}
#endif
#endif
