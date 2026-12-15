# 0014 World update phases

Status: accepted. Adopted 2026-12-08; frame retirement and subsystem boundaries updated 2026-12-13.
Roadmap: [W3-WORLD](../ROADMAP.md).

## Current ownership and retirement contract

The tables and migration plan below record the original design and earlier slices. Current behavior supersedes
their historical file offsets, cleanup scans and field visibility:

- `World::destroy_object` and `World::destroy_objects` retire one or more subtrees immediately. Commands and staged
  replacement use the same path. A repeated root, an overlapping subtree or an old generation is skipped. A
  standalone `Scene` has no runtime owners; its arena operations are not a substitute for destroying game objects.
- Each removal appends full handles to the same frame buffer. The operation processes just its own range before
  returning to the caller, including on paused frames. Nested helper removal appends a different range. A batch
  ends at a subtree owning a separate ribbon or terrain helper so it retires before the next root, preserving
  the free-list order of sequential destruction. Frame recording survives a mid-frame scene swap. Readers
  inspect `World::destroyed_this_frame()` without taking another reader's events. The opening cleanup clears the
  previous frame's range. A reset or successful restore discards old handles; out-of-frame edits use scratch space
  but do not accumulate a log. This is derived state, not part of saves, hashes or the wire format.
- The subtree walk carries the final transform for fading particles and positional sound. Audio indexes voices by
  owner and reindexes on compaction. Node removal checks both the name and generation, so a staged rebind survives.
  Prefab ownership is released on that same match. Each affected instance compacts its ordered members once
  per batch; command undo captures membership before removal and staged loads touch it only on commit. A
  defensive sweep for raw arena edits runs only when the root table is disproportionately large.
  Script and camera indices, parent child lists and joints are compacted once per batch. Animation, navigation,
  destruction, followers, ragdolls, skeletons, ribbons and authored terrain dispatch by the same retired IDs.
  Collision histories stay events. Both backends and layer lookups read `Scene::body_objects()` in physical
  slot order. Its derived bit index includes fixed bodies, helpers and mutable edits. Every read resolves the
  current generation and checks actual components, even before a tick. The interpolation pass drops plain
  decorations from the index. Destroy clears the bit; snapshot restore rebuilds it. This replaces discovery
  scans, not backend reconciliation: body components can change without a retirement event.
- At frame start the script host retains owner records in place and compacts each affected listener list once.
  It checks full handles against the live scene because out-of-frame edits and restores need not have entries
  in this frame's journal. Immediate dispatch still checks liveness just before invoking a timer or listener.
- Fixed-step interpolation visits moving bodies and slots exposed for edits, not every decoration. A reused slot is
  reclassified against its current occupant. Restore rebuilds the derived list. Planar queries cache a successful
  sync by scene revision until an edit, mutable solver access, backend reset or step. Failed syncs always retry.
- From other crates use `World::physics2d()` / `physics2d_mut()` and `nav()` / `nav_mut()`, like the existing 3D
  accessors. Use `gpu_skinning()` to read compute support and `animation::configure_gpu_skinning` to change device
  limits together. Prefer `animator()` / `animator_mut()` and `audio()` / `audio_mut()`; their fields remain public for
  legacy editor and web consumers. This is a Rust migration, not a change to Luau bindings or scene data.

## Context

W3-WORLD asks that `World` become owned subsystems with explicit update phases and no public field bag. Its
acceptance is narrow system APIs, a phase diagram and an ADR that describe ownership, and no behavior change in the
existing scenarios. ARCHITECTURE names the same debt as weak place 4 (`docs/dev/ARCHITECTURE.md:116`):
"`World` is a bag of public fields. Systems (animation, particles, nav, audio) keep side tables by
`ObjectId` and clean up by scanning."

This first slice makes no game-visible change. It declares the frame's phases as data
(`crates/spark-core/src/phases.rs`), makes `run_frame` record the phases it entered so a test can compare
the declaration with the run, and states who owns every `ObjectId`-keyed side table and how each one cleans up,
from code. Every field of `World` stays where it is: the public ones (`crates/spark-core/src/world.rs:67-101`) are
still public and nothing is moved, renamed or removed.

The `crates/spark-core/src/game.rs` anchors below name the call each phase entry covers inside
`run_frame_after_advance` (`game.rs:69-175`). The log records the entry next to that call; the call is
what the phase means. The line numbers are those of this change, where the recording sits next to the call it
covers.

## The frame's phases

Twelve phases in the canonical model order (`FramePhase::ALL`, `phases.rs:115-127`);
`frame_phases()` returns that order (`:193-195`). `FramePhase::owner` (`:150-155`) says
who runs the body: only `deferred_commands` and `replication` belong to the script host.
`FramePhase::profile_systems` (`:159-172`) says which `spark profile` system times it.

| phase | body run by | what runs inside it today | profile systems |
|---|---|---|---|
| `input` | core | `input.begin_fixed_step(i == 0)` `game.rs:98` once per fixed step; `input.end_fixed_steps()` `game.rs:124` after the loop, only when a step ran; `input.end_frame()` `game.rs:164` and `input.drop_carried()` `game.rs:166`, the latter only when the frame began paused | `input` |
| `object_scripts` | core calls, the script host answers | `game.fixed_update` `game.rs:105`, `game.update` `game.rs:134`, `game.late_update` `game.rs:149`, `game.draw` `game.rs:158`; inside each, the host runs the global callback and that stage's object scripts (`crates/spark-script/src/lib.rs` `fixed_update` :808, `update` :824, `late_update` :842, `draw` :886) | `scripts`, `update`, `fixed_update` |
| `fixed_simulation` | core | `scene.begin_interp_step` `game.rs:102`, `nav::update` `game.rs:109`, `physics::step` `game.rs:110`, `physics2d::step` `game.rs:113`, `scene.end_interp_step` `game.rs:118` | `physics`, `scene` |
| `deferred_commands` | script host | no call in `run_frame`: a boundary. The host flushes the callbacks queued during `update` at `crates/spark-script/src/lib.rs:838` (`runtime::flush_deferred`) | - |
| `animation` | core | `animation::update` `game.rs:145` | `animation` |
| `camera_rig` | core | Camera node re-sync after `late_update`, active rig, atmosphere | `other` |
| `particles` | core | Particle emitters, ribbons and 2D effects | `other` |
| `audio` | core | `audio::flush` `game.rs:171`; 3D sounds are recomputed inside it (`crates/spark-core/src/audio.rs:951`, `:965`) | `audio` |
| `replication` | script host | no call in `run_frame`: a boundary. The host dispatches the network messages once per frame at the frame's first script stage (`ensure_frame_started` `crates/spark-script/src/lib.rs:659-692`, `net::dispatch` `:690`) | - |
| `ui` | core | `ui.begin(&world.canvas, &world.input)` `game.rs:130`; `ui.end()` `game.rs:162` | `other` |
| `render_preparation` | core | `canvas.output_size` `game.rs:79`, `render.internal_size` `game.rs:80`, `canvas.begin_frame` `game.rs:81` (clears the draw state, takes the internal size), `branding.begin_frame` `game.rs:82`; the second entry is the camera node sync `scene.sync_camera_from_node` `game.rs:141` | `scene`, `other`, `render_submit` |
| `cleanup` | core | first entry: `physics.end_frame_events(ended)` `game.rs:88` and `physics2d.events.clear()` `game.rs:89`; last entry: `input.end_frame()` `game.rs:164` and `input.drop_carried()` `game.rs:166` | `input`, `other` |

## What the frame runs today

A frame is not a permutation of the model order: it re-enters phases. `frame_schedule(fixed_steps)`
(`phases.rs:198-223`) is the one declaration of what `run_frame` enters, in order:

```text
render_preparation   canvas cleared, internal size taken, branding started (game.rs:79-82)
cleanup              the previous frame's physics event queues retired (game.rs:88-89)
replication          boundary
input                (repeated once per fixed step)
object_scripts       ditto
fixed_simulation     ditto
input                end of the step loop (game.rs:124), only when at least one step ran
ui                   ui.begin (game.rs:130)
object_scripts       game.update (game.rs:134)
deferred_commands    boundary
render_preparation   camera node -> render camera (game.rs:141)
animation            animation::update (game.rs:145)
object_scripts       game.late_update (game.rs:149)
camera_rig           camera re-sync, rig and atmosphere update
particles            particles, ribbons and 2D emitters
object_scripts       game.draw (game.rs:158)
ui                   ui.end (game.rs:162)
cleanup              input.end_frame, input.drop_carried (game.rs:164, 166)
audio                audio::flush (game.rs:171)
```

For one fixed step the list is exactly:

```text
render_preparation, cleanup, replication, input, object_scripts, fixed_simulation, input,
ui, object_scripts, deferred_commands, render_preparation, animation,
object_scripts, camera_rig, particles, object_scripts, ui, cleanup, audio
```

For no fixed step it is the same list without the `input` / `object_scripts` /
`fixed_simulation` group and without the second `input`. With N steps the group runs N times,
between `replication` and the closing `input`.

Three places make the executed order differ from the model order, and each is deliberate:

1. `render_preparation` opens the frame and `cleanup` retires the previous frame's physics and 2D event
   queues before any step (`game.rs:79-89`). The canvas has to exist before anything draws into it, and a
   collision that happened in the frame that ended belongs to that frame, so both calls sit at the top of
   `run_frame` while the model order lists them last. `time.frame` still counts the frame that ended,
   which is why `end_frame_events` is given `ended = time.frame.saturating_sub(1)`
   (`game.rs:87`).
2. `ui` begins before the variable update so widgets see this frame's input (`game.rs:130`) and closes at
   the end of the frame (`game.rs:162`); the model order lists `ui` after `audio`.
3. The camera node is synced to the render camera twice: after `update` (`game.rs:141`, the second
   `render_preparation` entry) and again after `late_update` before particles (`game.rs:153`,
   inside the `camera_rig` entry), because either callback can move the node. The model lists one sync.

The executed list must equal the declaration, and a test says so. `PhaseLog::begin_frame`
(`phases.rs:245-251`) records the frame's fixed-step count, `run_frame` records each entry in order, and
`PhaseLog::matches_declared` (`:299-301`) compares `order()` with
`frame_schedule(fixed_steps())` order-sensitively, repeats and position included. That equality is asserted for
a windowed frame, a headless frame, a `check` frame and a `test` frame, and for a frame of several fixed
steps (`crates/spark-core/src/game.rs:219-273`, the test `every_frame_kind_executes_the_declared_phase_order`). `PhaseLog::worked` (`:283-285`) is false for the two boundaries in a CPU
run: core enters them, the script host does the work, and neither has a `spark profile` system of its own.

The log is world state: `PhaseLog` (`phases.rs:228-312`) lives in `World` behind
`World::phases()`, so a test or a tool reads the order of a frame without a profile run.
`order()` (`:267-269`) is the entry list, `calls(phase)` (`:277-279`) how often a
phase was entered, `worked(phase)` (`:283-285`) whether core ran its body, and
`fixed_steps()` (`:288-290`) the step count the frame resolved.

A restart or a hot reload calls `World::reset` from inside a script callback, in the middle of a frame
(`crates/spark-script/src/lib.rs:659-692`). `reset` does not clear the log: the entry list of the frame that
triggered it stays whole, `matches_declared` still holds, and the next `begin_frame` starts a new one
(`crates/spark-core/src/game.rs:277-308`, the test `a_mid_frame_reset_keeps_the_frames_phase_log`).
`PhaseLog::clear` (`phases.rs:305-307`) is for tools and tests, not for the frame path.

## Original side-table inventory (historical)

The destroy paths are `Scene::destroy` (`crates/spark-core/src/scene.rs:880-905`, the child object),
`doc::finish_replacing` `crates/spark-core/src/doc.rs:1121-1128` (a staged scene replace) and
`World::reset` (`world.rs:320-357`, hot reload and `restart()`). Each table below is cleaned by one of
four mechanisms: a sweep in the owner's update, a per-frame drain, a lazy sweep at insert or read, a per-step rebuild -
or not at all.

`crates/spark-core/src`:

| subsystem | table declaration | what inserts into it | cleanup rule |
|---|---|---|---|
| Animator instances | `Animator::instances: BTreeMap<ObjectId, Instance>` `animation.rs:146` | `animation::attach` `animation.rs:341` | Sweep at the start of `animation::update`: an instance whose root is gone is removed, its GPU jobs dropped and its deformed meshes returned to `spare` `animation.rs:596-604`. Reset: `Animator::clear` `:168-174` (`world.rs:350`) |
| Animator GPU jobs | `gpu_jobs: BTreeMap<ObjectId, GpuSkinJob>` `animation.rs:152`; the key is the posed object, the value names the instance root | `skin` `animation.rs:976` | Removed with the instance's parts `animation.rs:600` and rebuilt each pose (a re-skinned object is removed at `:965` before the new job is inserted). Reset as above |
| Animation graphs | No table of their own: the machine state is `Instance::machine` (`animation.rs:106`), the layers, IK and markers are fields of the same instance | `animation::sync` builds it from the `animator` component `animation.rs:1309-1327` | With its instance (`animation.rs:596-604`); no separate sweep |
| Animation events | `Animator::events: Vec<AnimationEvent>` `animation.rs:149`, each carrying `object: ObjectId` `:127` | `animation::update` extends it with the markers that fired `animation.rs:696-701`, built at `:743` | Per-frame drain: the host takes the whole list every `late_update` (`crates/spark-script/src/lib.rs:848` -> `take_events` `animation.rs:196-199`). The list is capped at 4096 entries `:696`; `clear` `:171`. An event is dropped by the consumer when its object is gone (`crates/spark-script/src/lib.rs:850-852`) |
| Particle emitters | `Particles::emitters: BTreeMap<ObjectId, Emitter>` `particles.rs:384` | `start` (from `attach`) `particles.rs:421`, and `sync` `:461` | `update` stops an emitter whose object is gone and removes it once its particles are dead `particles.rs:540-542`; `drop_runtime` removes it at once `:443-449`. Reset: `Particles::clear` `:499-501` (`world.rs:351`) |
| Particle draw object | `Emitter::drawn: Option<(ObjectId, MeshId)>` `particles.rs:317` - a transient object the emitter draws with | `draw` `particles.rs:636` | Destroyed with the emitter (`particles.rs:445-448`); if the world dropped it the mesh is kept and the object treated as absent (`:561-562`) |
| Nav walkers | `Nav::agents: BTreeMap<ObjectId, Agent>` `nav.rs:377` | `nav::go_on` `nav.rs:449` | Sweep in `nav::update`: agents whose object is gone are dropped `nav.rs:484`; rebaking the grid or the mesh drops the agents of that mode `:392`, `:398`. Reset: `Nav::clear` `:430-432` (`world.rs:352`) |
| Audio 3D sounds | `Audio::spatial: Vec<Spatial>` `audio.rs:379`; the source is `SoundSource::Object(ObjectId)` `audio.rs:16` | `Audio::play_at` `audio.rs:596` | NO cleanup by object. `update_spatial` drops an entry when the sound is no longer playing `audio.rs:662` and keeps the object's last position once the object is gone `:663-667`; `update_occlusion` does the same `:621-626`. `reset_mixer` clears the list `:826` (`world.rs:346-348`) |
| Physics joints | `Physics::joints: BTreeMap<u64, Joint>` `physics.rs:553` (keyed by joint number; `Joint { a, b }` `:272-274`) | `Physics::add_joint` `physics.rs:638-642`, from the Luau path `crates/spark-script/src/physics.rs:564` and from `spawn_ragdoll` `physics.rs:524-531` | The backend removes a joint whose object is gone at the next step: `sync_joints` `crates/spark-physics/src/lib.rs:229-234`. Reset: `Physics::clear` `physics.rs:757` (`world.rs:340`) |
| Physics collision events | `Physics::events: Vec<Collision>` `physics.rs:548` (each event holds two `ObjectId`s); `recent: VecDeque<(u64, Collision)>` `:551` | the backend pushes each step `crates/spark-physics/src/lib.rs:585` | Per-frame drain `Physics::end_frame_events` `physics.rs:595-602`, called at `game.rs:88`, which moves them to `recent` (ring of 64, `physics.rs:540`). Reset: `clear` `:756` |
| Physics ragdolls | `Physics::ragdolls: Vec<ObjectId>` `physics.rs:561` (model roots) | `spawn_ragdoll` `physics.rs:533-535` | Sweep in `physics::step` `physics.rs:839`; reset through `clear` `:760` |
| Physics bodies (backend) | `RapierBackend::entries: BTreeMap<ObjectId, Entry>` `crates/spark-physics/src/lib.rs:163` | `create` `lib.rs:290` | Sweep in `sync_bodies`: bodies that left the scene or lost their `body` component are removed before the step `lib.rs:314-322`. Reset: backend `clear` `lib.rs:675-679` |
| Physics2d joints | `Physics2d::joints: BTreeMap<u64, Joint2d>` `physics2d.rs:327` (`Joint2d { a, b }` `:222-223`) | `Physics2d::add_joint` `physics2d.rs:416`, from `crates/spark-script/src/physics2d.rs:485` | The planar backend removes the world's joints whose bodies are gone at the next step `crates/spark-physics/src/planar.rs:291-299`. Reset: `Physics2d::clear` `physics2d.rs:367-376` (`world.rs:343`) |
| Physics2d collision events | `Physics2d::events: Vec<Collision>` `physics2d.rs:321`; `recent` `:322` | `Physics2d::record` `physics2d.rs:378-384`, called from `planar.rs:351` and `:357` | `events` is cleared at the start of every frame `game.rs:89`; `recent` is the same 64-entry ring. Reset: `clear` `physics2d.rs:369-370` |
| Physics2d contacts | `RapierBackend2d::contacts: BTreeMap<(ObjectId, ObjectId), bool>` `crates/spark-physics/src/planar.rs:173` | Rebuilt every step in `record_contacts` `planar.rs:332-360` | Rebuilt per step (`self.contacts = now` `:360`), so a pair whose objects are gone disappears with the rebuild. Backend `clear` `planar.rs:444-446` |
| Physics2d bodies (backend) | `RapierBackend2d::entries: BTreeMap<ObjectId, Entry>` `planar.rs:170` | `entries.entry` `planar.rs:215` | Rebuilt per step: `entries.retain` removes bodies that are no longer in the scene `planar.rs:200-207` |
| UI | No `ObjectId` appears in `crates/spark-core/src/ui.rs`; widget state is keyed by widget ids (`u64`) and scroll areas by their own id | - | Per frame `ui.begin` swaps `widgets_prev`, forgets scroll areas older than 3600 frames and clears the focused widget when it is gone `ui.rs:519-539`. Reset: `World::reset` replaces the whole `Ui` `world.rs:356` |
| Canvas draw state | No `ObjectId` appears in `crates/spark-core/src/canvas.rs` | - | Every frame `canvas.begin_frame` clears vertices, batches, transform, stack and clip `canvas.rs:233-245`; `Canvas::reset` `:254-260` (`world.rs:354`) |
| Scene node arena and its object lists | `Scene::slots` / `free` `crates/spark-core/src/scene.rs:547-548`; `Object::children: Vec<ObjectId>` `:193`; `scripted: Vec<(u64, ObjectId)>` `:559`; `camera_nodes: Vec<ObjectId>` `:565`; `script_props_changed: Vec<ObjectId>` `:568` | `Scene::add` pushes a child `:868`, registers a script `:870-872` (through `register_script` `:767-771`) and a camera node `:873-875`; `Scene::set_script` `:780-792`; `mark_script_props_changed` `:815-819` | `Scene::destroy` removes the id from its parent's children `:883`, from `camera_nodes` `:894-896` and from `scripted` (`unregister_script` `:773-776`, called at `:900-902`), and frees the slot `:898`. `script_props_changed` is NOT swept on destroy: it is drained by `take_script_props_changed` `:823-825` and the consumer skips ids that are gone (`crates/spark-script/src/object_scripts.rs:694`); `Scene::reset` clears it `:610` |
| Node index | `NodeIndex::map: HashMap<NodeId, ObjectId>` `crates/spark-core/src/node_id.rs:110` | `bind_node` `node_id.rs:187`, reached through `node_id()` `:144-151` | Lazy sweep inside `bind_node` when the map holds more than 64 entries and twice the scene `node_id.rs:180-184`; every read validates the object's own id `:138-141`. Reset: `clear` `:123` (`world.rs:335`) |
| Prefab instances | `PrefabTable::map: HashMap<NodeId, PrefabInstance>` `doc.rs:172` (NodeIds only, `doc.rs:163`) | `register_prefab_instance` `doc.rs:190` | Lazy sweep on insert above 32 entries `doc.rs:184-189`; every read filters by a live root `:194-201`. Reset: `clear` `:176` (`world.rs:336`) |

`crates/spark-script/src` (the script host, read-only for this ADR):

| subsystem | table declaration | what inserts into it | cleanup rule |
|---|---|---|---|
| Object script instances | `ObjectScripts::instances: Vec<Instance>` `object_scripts.rs:109` (each `id: ObjectId`) and `by_object: HashMap<ObjectId, usize>` `:110` | `attach` pushes the instance `object_scripts.rs:928` and its index `:931` | `sync` retires the instances whose object or script is gone, comparing `Scene::scripted` `object_scripts.rs:663-683`; `before_destroy` retires the object and its descendants at destroy `:1026-1048`; `compact` rebuilds `by_object` `:160-163`; `clear` `:145-149` |
| Script-owned listeners and timers | `Runtime::owned: Vec<(ObjectId, Owned)>` `runtime.rs:85` | `listen` `runtime.rs:102-108`, `own_timer` `:111-116` | Sweep once per frame in `drop_dead_owners`, before any timer or callback `runtime.rs:127-148`, called from `runtime::begin_frame` `:313-314`; a queued job also checks `alive` `:156-161`, `:371-372`; `clear` `:93-99` |
| Replication, client side | `Replication::received: HashMap<u16, Received>` `replicate.rs:223`, each `oid: ObjectId` `:132` | the SPAWN message `replicate.rs:763` | `client_frame` keeps only replicas whose object exists `replicate.rs:1277`; a re-spawn removes the old copy and destroys that object first `:729-738` |
| Replication, host side | `Replication::sent: Vec<Sent>` `replicate.rs:215` (`oid` `:112`) and `numbers: HashMap<NodeId, u16>` `:225` | `net.replicate` `replicate.rs:391`, `:760` | `host_frame` sends DESPAWN for objects that are gone and drops those entries `replicate.rs:479-488`; `numbers` is re-keyed on a re-spawn `:729` |

`crates/spark-render/src` (renderer state, outside this slice's migration):

| subsystem | table declaration | what inserts into it | cleanup rule |
|---|---|---|---|
| Skinned draws | `Skinning::draws: HashMap<ObjectId, SkinDraw>` `skinning.rs:171` | `skinning.rs:314` | Swept every frame against the objects this frame's batches draw: `draws.retain` `skinning.rs:365`, `alive` built at `:307-312` |
| Palette slices | `PalettePlan::slices: BTreeMap<ObjectId, PaletteSlice>` `skinning.rs:100` | `PalettePlan::push` `skinning.rs:115` | Rebuilt per frame (`PalettePlan::new` `:237`) and dropped, so no sweep is needed |

The editor and CLI hold transient `Vec<ObjectId>`s that live for one operation
(`crates/spark-editor/src/scene/view.rs:99`, `crates/spark-cli/src/map_cmd.rs:411-412`); they are tool state,
not subsystem state.

Two references are not tables and are covered by the rows above: a sound's `SoundSource::Object`
(`audio.rs:16`) and a queued timer or listener's owner (`crates/spark-script/src/runtime.rs:17`,
`:34`).

## Original migration plan (historical)

One subsystem per slice, in this order. Each slice keeps the public Luau API and the existing scenario tests unchanged;
the acceptance of W3-WORLD (no behavior change) applies to every one of them. Each slice ends with private fields on
`World`, a narrow accessor, and the subsystem's cleanup rule next to its table instead of a scan of the scene.

1. **Animator.** Fields `World.animator` (`world.rs:84`) and its device limits
   `gpu_skinning`, `gpu_skinning_max_bytes`, `gpu_skinning_max_workgroups` (`world.rs:86-89`).
   API: `World::animator()` / `World::animator_mut()`; the free functions in `spark_core::animation`
   stay the public path. Table: `Animator::instances` and `gpu_jobs` stay private. Cleanup: the frame hands
   `animation::update` the ids destroyed since the last frame (`Scene::take_destroyed`, added by
   slice 7) and the scan at `animation.rs:596` goes away.
2. **Particles (ownership implemented).** Read `World::particles()`. Start or pause births with
   `World::set_particle_emitting`; use `particles::attach`, `burst` and `remove` for the other controls.
   `World::destroy_object` passes the final transform down the removed subtree once. The existing update
   loop drains detached effects without a separate stop pass, preserving their last transform and retaining
   any streamed sprite until the effect expires. Explicit `sync` after commands and restores still reconciles
   components through the sparse runtime index. A frame-wide destruction list for other systems remains open.
3. **Nav.** Field `World.nav` (`world.rs:93`). API: `World::nav()`; `nav::go`,
   `nav::stop`, `nav::update` stay. Table: `Nav::agents` stays private. Cleanup: the destroyed
   ids replace the scene check in `nav::update` (`nav.rs:484`).
4. **Audio.** Field `World.audio` (`world.rs:78`). API: `World::audio()`. Table: the
   `spatial` list stays private behind `play_at`, `set_source`, `note_position`.
   Cleanup: a destroyed id turns its source into `SoundSource::Point(last_pos)` at the moment the id is
   destroyed, instead of the two `scene.contains` checks inside `update_spatial`
   (`audio.rs:663-667`) and `update_occlusion` (`:621-626`).
5. **Physics (3D).** Field `World.physics` (`world.rs:76`). API: `World::physics()`; bodies stay
   components on `Object`, so nothing new is public. Table: `Physics::joints` is already private behind
   `add_joint`/`remove_joint`/`joints`; the backend entries stay in the backend. Cleanup:
   `physics::step` receives the destroyed ids and removes their joints and bodies, replacing the two scene
   scans `spark-physics/src/lib.rs:314-322` and `:230-234`.
6. **Physics2d.** Field `World.physics2d` (`world.rs:77`). Same shape as slice 5 for
   `Physics2d::joints` and the planar backend's entries, joints and contacts
   (`crates/spark-physics/src/planar.rs:170-173`).
7. **Scene and its identifiers.** Fields `World.scene` (`world.rs:67`), `nodes`
   (`:102`), `prefabs` (`:104`). API: `World::scene()` and the existing
   `find_node`/`node_id` (`node_id.rs:138-156`); add
   `Scene::take_destroyed() -> Vec<ObjectId>`, the one list slices 1-6 and the script host read. Tables: the
   scene's object lists and the two maps stay private. Cleanup: `Scene::destroy` pushes every id it frees into
   that list, so a sweep is not how a subsystem learns about a destroy.
8. **UI, canvas and branding.** Fields `World.ui` (`world.rs:101`), `canvas`
   (`:79`), `branding` (`:81`). API: `World::ui()`, `World::canvas()`. No table
   holds an `ObjectId`; their cleanup is the frame boundary, which the `ui` and
   `render_preparation` phases now name.
9. **Render settings, overlay and window.** Fields `World.render` (`world.rs:75`), `debug`
   (`:98`), `window` (`:94`), `serve` (`:96`). API:
   `World::render()` / `World::render_mut()` and the setters a game uses today. No `ObjectId`
   table.
10. **Remaining singletons.** Fields `assets` (`world.rs:68`), `input` (`:68`), `time`
   (`:69`), `profile` (`:70-72`) and the private `script_failures`, `quit`,
   `restart`, `resets`, `level` (`:105-109`). API: one accessor each and the request
   methods that replace the public flags (`quit`/`restart` already have callers through
   `World` methods). No `ObjectId` table.

End state: `World` holds private fields and narrow accessors, no public field bag; every subsystem's
`ObjectId` table is cleaned by the list of destroyed ids it is handed once per frame, and the scans, lazy
sweeps and per-frame drains in the table above are gone or documented where they remain (a per-frame event drain is
still the right rule for events).

**What stays public in this first slice:** all of it (slice 2 below makes `physics` crate-private and nothing
else). The public field set of `World` as it stands
(`world.rs:67-101`) does not change, no accessor is removed, and no Luau name changes. The private fields
(`nodes`, `prefabs`, `script_failures`, `quit`, `restart`, `resets`,
`level`) stay private.

## Slice 2: the 3D physics field is private

Plan item 5 below, landed as slice 2 of this wave. `World::physics` went from `pub physics: Physics`
(`world.rs:76` before this change) to `pub(crate) physics: Physics` (`crates/spark-core/src/world.rs:79`), so
outside `spark-core` the field does not exist and the only path is the accessor pair: `World::physics()`
(`world.rs:132`) to read, `World::physics_mut()` (`:137`) to change. The pair carries a doctest
(`world.rs:126-131`) that sets gravity through `physics_mut()` and reads it back through `physics()`, so removing
either accessor breaks `cargo test --doc`. `physics2d` (`:80`) is untouched; it is
plan item 6.

The four settings stay public fields of `Physics` (`crates/spark-core/src/physics.rs:543-563`): `gravity`,
`enabled`, `events` and `recent`. The event bag gained two owning methods next to the frame drain,
`Physics::push_event` (`physics.rs:605`) and `Physics::take_events` (`:610`), because the two outside writers
that used to reach into the list now name the operation: the backend's step
(`crates/spark-physics/src/lib.rs:585`) and the script host's per-frame drain
(`crates/spark-script/src/physics.rs:662`).

The migration is mechanical and confined to the receiver. Every read became `world.physics().<call>` and every
write `world.physics_mut().<call>`: `crates/spark-script` (3 source files and 15 test files) and
`crates/spark-physics` (1 source file and 3 test files). That diff is 20 files, 104 insertions and 102 deletions,
and every changed line is the same receiver token - two lines were rewrapped to stay inside the repository's
`max_width = 140`, and one `&world.physics` initialiser lost its `&`. No assertion, literal, scenario string or
test name changed. The suites of both crates pass unchanged: spark-physics `physics` (15 passed, the pre-existing
release-only budget test ignored), `compound` (6), `planar` (6) and its unit tests (3); spark-script `ragdoll`,
`scenes`, `physics2d` and the ten binding targets that install the backend, its `#[ignore]`d benchmark target
staying ignored.

Inside `spark-core` the field stays reachable, deliberately: a frame call such as
`world.audio.update_occlusion(&world.scene, &world.physics)` (`crates/spark-core/src/audio.rs:950`) borrows three
fields of one `World` at once, while an accessor method takes the whole `World`; expressing it needs a
split-borrow shape or a temporary tuple, which belongs to the cleanup half of item 5, not to a rename. Those call
sites move when `physics::step` is handed the ids destroyed since the last frame, which retires the two scene
scans (`crates/spark-physics/src/lib.rs:230-234`, `:314-322`).

### The compile error this buys

Assigning gravity from outside `spark-core` is now a compile error. This is the expression
`crates/spark-physics/tests/compound.rs:8` used before this slice and now writes as
`world.physics_mut().gravity = Vec3::ZERO;`, compiled against the built crate with the repository toolchain
(`rustc 1.99.1`):

```text
$ rustc --edition 2021 --extern spark_core=libspark_core-70d7e9d32f033f26.rlib -L dependency=target/debug/deps private_field.rs
error[E0616]: field `physics` of struct `World` is private
 --> private_field.rs:4:11
  |
4 |     world.physics.gravity = spark_core::Vec3::ZERO;
  |           ^^^^^^^ private field

error: aborting due to 1 previous error
```

The same file written with the accessors (`world.physics_mut().gravity = ...` plus a `world.physics().gravity`
read) compiles, exit 0: the error is the privacy boundary, not a missing API.

What remains of W3-WORLD is untouched by this slice: every other field in "What stays public in the first slice"
stays public, plan items 1-4 and 6-10 stand as written, and the cleanup half of item 5 (destroyed ids instead of
the scene scans) is not here.

## Consequences at adoption (historical)

- The frame's order is now data and is enforced. `PhaseLog::matches_declared` compares what
  `run_frame` entered with `frame_schedule(fixed_steps())`, order-sensitively, for a windowed frame,
  a headless frame, a `check` frame and a `test` frame, and for a frame of several fixed steps. A phase
  added to or reordered in `run_frame` without being added to the declaration fails a test. The canonical
  order and the twelve indices are pinned (`phases.rs:325-357`), so inserting a phase cannot silently renumber
  the log arrays.
- The boundaries are visible. `worked()` reports false for `replication` and
  `deferred_commands` in a CPU run: the host does their work, so a reader of the log cannot mistake a boundary
  for a phase core ran.
- It is still a bag. Every field of `World` is public, and the subsystem tables above are private but reachable
  only through their owners. Cleanup rules are still mixed: a sweep in the owner's update (animator, particles, nav,
  ragdoll list, backend bodies), a per-frame drain (collision events, animation events), a lazy sweep at insert or read
  (node index, prefab table), a per-step rebuild (2D contacts, 2D backend entries) - and no rule at all for a 3D sound
  on a destroyed object, which keeps its last position.
- `spark profile` still reports ten systems, not the phases. The names
  (`crates/spark-core/src/profile.rs:28-39`, printed at `:60-73`) are not the phase names, and this
  slice does not rename them: their output is published by `spark profile --json`
  (`crates/spark-cli/src/profile.rs:1-8`, `:63-64`) and by `spark inspect --json`
  (`crates/spark-cli/src/report.rs:231`). The mapping states the gap instead of hiding it:
  `input` is timed as `input`; `object_scripts` as `scripts`,
  `update` and `fixed_update` (one phase, three systems, because a callback stage is timed by the
  callback); `fixed_simulation` as `physics` and `scene`; `animation` as
  `animation`; `audio` as `audio`; `render_preparation` as `scene`,
  `other` and `render_submit` (the renderer times its own submit);
  `cleanup` as `input` and `other`; `particles` and `ui` as
  `other`, together with the canvas, branding and UI housekeeping; and the two boundaries have no system,
  because the script host times its own body. Renaming the systems to the phase names is a later slice, and it changes
  the JSON of two commands, so it needs its own ADR entry.
- Slices 1-10 change no Luau binding, no scene file and no scenario test. They remove public fields one subsystem at a
  time, which is the only part of W3-WORLD a game could notice - a Rust caller, not a Luau one.