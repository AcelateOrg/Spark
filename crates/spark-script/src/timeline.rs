//! Timed events and property animation for in-game sequences.

use mlua::{Lua, Table, UserDataRef};

use crate::convert::{LuaResult, must_exist, rt, with};
use crate::types::Obj;

pub(crate) fn install(lua: &Lua) -> LuaResult<()> {
    // The control closure belongs to this play, not to an actor or a clip name. A script
    // can start another animation while a scene is paused without losing it on cancellation.
    let play = lua.create_function(|lua, (actor, clip, opts): (UserDataRef<Obj>, String, Table)| {
        must_exist(lua, actor.0)?;
        let params = crate::model::anim_params(Some(opts))?;
        let lease = with(lua, |w| spark_core::animation::play_scoped(w, actor.0, &clip, params).map_err(rt))?;
        lua.create_function(move |lua, paused: Option<bool>| {
            if let Some(paused) = paused {
                lease.pause(paused);
                Ok(())
            } else {
                with(lua, |w| {
                    lease.stop(w);
                    Ok(())
                })
            }
        })
    })?;
    lua.load(include_str!("timeline.luau")).set_name("=spark.timeline").call::<()>(play)
}

// Headless play tests can see sound requests, but not whether transport targeted the right
// voice. Observe the actual commands delivered by the cut-scene to a device-free mixer.
#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use spark_core::{AudioBackend, AudioCommand, Game, Key, SoundId, World, run_frame};

    #[test]
    fn cutscene_pauses_resumes_and_stops_its_own_voice() {
        use AudioCommand::{Pause, PauseBus, Play, Stop, StopBus};
        struct Mixer(Arc<Mutex<Vec<AudioCommand>>>);

        impl AudioBackend for Mixer {
            fn apply(&mut self, commands: Vec<AudioCommand>) {
                self.0.lock().unwrap().extend(
                    commands
                        .into_iter()
                        .filter(|cmd| matches!(cmd, Play { .. } | Pause { .. } | Stop { .. } | PauseBus { .. } | StopBus { .. })),
                );
            }
            fn is_playing(&self, _: SoundId) -> bool {
                true
            }
        }

        let main = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/games/gameplay/cutscene/main.luau");
        let mut game = crate::ScriptGame::new(main).hot_reload(false);
        let mut world = World::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        world.audio_mut().set_backend(Box::new(Mixer(log.clone())));
        game.start(&mut world);
        for frame in 0..100 {
            if matches!(frame, 30 | 31 | 50 | 51) {
                world.input.key_event(Key::Space, matches!(frame, 30 | 50));
            }
            run_frame(&mut game, &mut world, 1.0 / 60.0);
            assert!(game.error().is_none(), "{:?}", game.error());
        }
        let commands = log.lock().unwrap();
        assert!(
            matches!(
                commands.as_slice(),
                [Play { id: a, .. }, Pause { id: b, paused: true, .. }, Pause { id: c, paused: false, .. }, Stop { id: d, .. }]
                    if a == b && b == c && c == d
            ),
            "expected one bounded voice, not another sound or the entire mixer bus: {commands:?}"
        );
    }
}
