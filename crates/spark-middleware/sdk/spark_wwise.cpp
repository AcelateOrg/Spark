// The bridge between Spark and Wwise. Compile it against your own Wwise SDK (see "FMOD and Wwise" in the manual) into
// spark_wwise.dll, libspark_wwise.so or libspark_wwise.dylib, and put that into native/bin/<system>/ of the game.
//
// It uses only calls that the integration sample of the SDK shows. Two places differ between releases of Wwise and may
// need a change: the include of the default file reader, and the plug-ins your project uses (both are marked).

#include "spark_wwise.h"

#include <cmath>
#include <cstdio>
#include <cstring>
#include <deque>
#include <map>
#include <mutex>

#include <AK/AkWwiseSDKVersion.h>
#include <AK/MusicEngine/Common/AkMusicEngine.h>
#include <AK/SoundEngine/Common/AkMemoryMgr.h>
#include <AK/SoundEngine/Common/AkModule.h>
#include <AK/SoundEngine/Common/AkSoundEngine.h>
#include <AK/SoundEngine/Common/AkStreamMgrModule.h>
#include <AK/Tools/Common/AkPlatformFuncs.h>

// Change 1: from samples/SoundEngine/<system>/ of the SDK; that folder and samples/SoundEngine/Common have to be on the
// include path, and the .cpp files beside it are compiled with this one.
#include <AkDefaultIOHookDeferred.h>

// Change 2: the plug-ins of your project. Vorbis is what most banks need.
#include <AK/Plugin/AkVorbisDecoderFactory.h>

namespace {

CAkDefaultIOHookDeferred g_files;
bool g_running = false;

struct Beat {
    int32_t bar = 1;
    int32_t beat = 0;
};

std::mutex g_lock;
std::deque<spark_wwise_note> g_notes;
std::map<AkPlayingID, Beat> g_beats;
const size_t MOST_NOTES = 4096;

void put(const spark_wwise_note &note) {
    if (g_notes.size() < MOST_NOTES || note.kind == SPARK_WWISE_ENDED) {
        g_notes.push_back(note);
    }
}

// Called on the thread of Wwise.
void heard(AkCallbackType type, AkCallbackInfo *info) {
    std::lock_guard<std::mutex> guard(g_lock);
    spark_wwise_note note = {};
    if (type == AK_EndOfEvent) {
        note.kind = SPARK_WWISE_ENDED;
        note.playing = static_cast<AkEventCallbackInfo *>(info)->playingID;
        g_beats.erase(note.playing);
    } else if (type == AK_Marker) {
        const AkMarkerCallbackInfo *marker = static_cast<AkMarkerCallbackInfo *>(info);
        note.kind = SPARK_WWISE_MARKER;
        note.playing = marker->playingID;
        if (marker->strLabel) {
            std::snprintf(note.name, sizeof note.name, "%s", marker->strLabel);
        }
    } else if (type == AK_MusicSyncBeat || type == AK_MusicSyncBar) {
        const AkMusicSyncCallbackInfo *music = static_cast<AkMusicSyncCallbackInfo *>(info);
        Beat &beat = g_beats[music->playingID];
        if (type == AK_MusicSyncBar) {
            // Comes with the first beat of the bar.
            if (beat.beat > 0) {
                beat.bar += 1;
            }
            beat.beat = 0;
            return;
        }
        beat.beat += 1;
        note.kind = SPARK_WWISE_BEAT;
        note.playing = music->playingID;
        note.bar = beat.bar;
        note.beat = beat.beat;
        const float seconds = music->segmentInfo.fBeatDuration;
        note.tempo = seconds > 0.0f ? 60.0f / seconds : 0.0f;
    } else {
        return;
    }
    put(note);
}

} // namespace

extern "C" {

uint32_t spark_wwise_abi(void) { return SPARK_WWISE_ABI; }

const char *spark_wwise_version(void) { return AK_WWISESDK_VERSIONNAME_SHORT; }

int32_t spark_wwise_start(const spark_wwise_settings *settings) {
    if (g_running) {
        return AK_Fail;
    }
    AkMemSettings memory;
    AK::MemoryMgr::GetDefaultSettings(memory);
    AKRESULT result = AK::MemoryMgr::Init(&memory);
    if (result != AK_Success) {
        return result;
    }

    AkStreamMgrSettings streams;
    AK::StreamMgr::GetDefaultSettings(streams);
    if (!AK::StreamMgr::Create(streams)) {
        AK::MemoryMgr::Term();
        return AK_Fail;
    }
    AkDeviceSettings device;
    AK::StreamMgr::GetDefaultDeviceSettings(device);
    result = g_files.Init(device);
    if (result != AK_Success) {
        AK::IAkStreamMgr::Get()->Destroy();
        AK::MemoryMgr::Term();
        return result;
    }
    if (settings->banks) {
        AkOSChar *path = nullptr;
        CONVERT_CHAR_TO_OSCHAR(settings->banks, path);
        g_files.SetBasePath(path);
    }
    if (settings->language) {
        AkOSChar *language = nullptr;
        CONVERT_CHAR_TO_OSCHAR(settings->language, language);
        AK::StreamMgr::SetCurrentLanguage(language);
    }

    AkInitSettings init;
    AkPlatformInitSettings platform;
    AK::SoundEngine::GetDefaultInitSettings(init);
    AK::SoundEngine::GetDefaultPlatformInitSettings(platform);
    result = AK::SoundEngine::Init(&init, &platform);
    if (result == AK_Success) {
        AkMusicSettings music;
        AK::MusicEngine::GetDefaultInitSettings(music);
        result = AK::MusicEngine::Init(&music);
        if (result != AK_Success) {
            AK::SoundEngine::Term();
        }
    }
    if (result != AK_Success) {
        g_files.Term();
        AK::IAkStreamMgr::Get()->Destroy();
        AK::MemoryMgr::Term();
        return result;
    }
    AK::SoundEngine::SetMaxNumVoicesLimit(static_cast<AkUInt16>(settings->voices));
    g_running = true;
    return 0;
}

void spark_wwise_stop(void) {
    if (!g_running) {
        return;
    }
    g_running = false;
    AK::SoundEngine::StopAll();
    AK::SoundEngine::RenderAudio();
    AK::MusicEngine::Term();
    AK::SoundEngine::Term();
    g_files.Term();
    if (AK::IAkStreamMgr::Get()) {
        AK::IAkStreamMgr::Get()->Destroy();
    }
    AK::MemoryMgr::Term();
    std::lock_guard<std::mutex> guard(g_lock);
    g_notes.clear();
    g_beats.clear();
}

static int32_t answer(AKRESULT result) { return result == AK_Success ? 0 : static_cast<int32_t>(result); }

int32_t spark_wwise_update(void) { return answer(AK::SoundEngine::RenderAudio()); }

int32_t spark_wwise_suspend(int32_t on) {
    const AKRESULT result = on ? AK::SoundEngine::Suspend(false) : AK::SoundEngine::WakeupFromSuspend();
    AK::SoundEngine::RenderAudio();
    return answer(result);
}

int32_t spark_wwise_volume(float volume) {
    // 0 is the main output; the volume is in decibels.
    const float db = volume > 0.0001f ? 20.0f * std::log10(volume) : -96.3f;
    return answer(AK::SoundEngine::SetOutputVolume(0, db));
}

int32_t spark_wwise_load_bank(const void *bytes, uint32_t size, uint32_t *bank) {
    AkBankID id = 0;
    const AKRESULT result = AK::SoundEngine::LoadBankMemoryCopy(bytes, size, id);
    *bank = id;
    return answer(result);
}

int32_t spark_wwise_unload_bank(uint32_t bank) { return answer(AK::SoundEngine::UnloadBank(bank, nullptr)); }

int32_t spark_wwise_add(uint64_t object, const char *name) { return answer(AK::SoundEngine::RegisterGameObj(object, name)); }

int32_t spark_wwise_remove(uint64_t object) { return answer(AK::SoundEngine::UnregisterGameObj(object)); }

int32_t spark_wwise_place_object(uint64_t object, const spark_wwise_place *p) {
    // Wwise is left-handed.
    AkSoundPosition at;
    at.Set(p->position[0], p->position[1], -p->position[2], p->forward[0], p->forward[1], -p->forward[2], p->up[0], p->up[1],
           -p->up[2]);
    return answer(AK::SoundEngine::SetPosition(object, at));
}

int32_t spark_wwise_listeners(const uint64_t *objects, uint32_t count) {
    AkGameObjectID ids[8];
    if (count > 8) {
        return AK_InvalidParameter;
    }
    for (uint32_t i = 0; i < count; ++i) {
        ids[i] = objects[i];
    }
    return answer(AK::SoundEngine::SetDefaultListeners(ids, count));
}

int32_t spark_wwise_post(const char *event, uint64_t object, uint32_t *playing) {
    const AkUInt32 flags = AK_EndOfEvent | AK_Marker | AK_MusicSyncBeat | AK_MusicSyncBar | AK_EnableGetSourcePlayPosition;
    *playing = AK::SoundEngine::PostEvent(event, object, flags, heard, nullptr);
    return *playing == AK_INVALID_PLAYING_ID ? AK_IDNotFound : 0;
}

void spark_wwise_stop_playing(uint32_t playing, int32_t milliseconds) { AK::SoundEngine::StopPlayingID(playing, milliseconds); }

void spark_wwise_pause(uint32_t playing, int32_t on) {
    // The names of the actions moved between releases.
    using namespace AK::SoundEngine;
    ExecuteActionOnPlayingID(on ? AkActionOnEventType_Pause : AkActionOnEventType_Resume, playing);
}

int32_t spark_wwise_seek(const char *event, uint64_t object, uint32_t playing, int32_t milliseconds) {
    return answer(AK::SoundEngine::SeekOnEvent(event, object, static_cast<AkTimeMs>(milliseconds), false, playing));
}

int32_t spark_wwise_position(uint32_t playing, int32_t *milliseconds) {
    AkTimeMs at = 0;
    const AKRESULT result = AK::SoundEngine::GetSourcePlayPosition(playing, &at);
    *milliseconds = at;
    return answer(result);
}

int32_t spark_wwise_parameter(const char *name, float value, uint64_t object, uint32_t playing) {
    if (playing) {
        return answer(AK::SoundEngine::SetRTPCValueByPlayingID(name, value, playing));
    }
    return answer(AK::SoundEngine::SetRTPCValue(name, value, object ? object : AK_INVALID_GAME_OBJECT));
}

int32_t spark_wwise_switch(const char *group, const char *name, uint64_t object) {
    return answer(AK::SoundEngine::SetSwitch(group, name, object));
}

int32_t spark_wwise_state(const char *group, const char *name) { return answer(AK::SoundEngine::SetState(group, name)); }

int32_t spark_wwise_next(spark_wwise_note *note) {
    std::lock_guard<std::mutex> guard(g_lock);
    if (g_notes.empty()) {
        return 0;
    }
    *note = g_notes.front();
    g_notes.pop_front();
    return 1;
}

} // extern "C"
