//! Micro benchmark of the hot Object field accessors (C-7): read and write `obj.position` (and the other generated
//! fields) on 10k objects per frame.
//!
//! These are `#[ignore]` because a debug build is an order of magnitude slower, not because they prove nothing:
//! each case prints the best of several runs and asserts it stayed inside its budget. `tools/verify.py` runs them
//! in the release gate:
//! `cargo test -p spark-script --release --test bind_bench -- --ignored --nocapture --test-threads=1`

use std::time::{Duration, Instant};

use spark_core::{Game, World, run_frame};
use spark_script::ScriptGame;

const OBJECTS: usize = 10_000;
const FRAMES: usize = 40;
const RUNS: usize = 5;

/// Every budget is this many times the value measured on the gate machine, so noise (a scheduler hiccup, a
/// thermal step, another job on the same box) cannot fail a case that is still near its baseline.
/// The observed spread reached about 1.8x on that machine.
const HEADROOM: f64 = 2.5;

/// Best (lowest) time per frame of one case over [`RUNS`] back-to-back runs, with extra spawn properties (`", body = \"static\""`) for objects that need a component.
fn bench_with(props: &str, body: &str) -> Duration {
    (0..RUNS).map(|_| bench_round(props, body)).min().unwrap()
}

/// Best (lowest) time per frame of each case over [`RUNS`] interleaved rounds.
///
/// Interleaving spreads a case's samples across the whole test, so one loaded moment (another build, a background
/// task) can spoil one sample per case instead of all of them.
fn bench_cases(props: &str, cases: &[&str]) -> Vec<Duration> {
    let mut best = vec![Duration::MAX; cases.len()];
    for _ in 0..RUNS {
        for (slot, body) in best.iter_mut().zip(cases) {
            *slot = (*slot).min(bench_round(props, body));
        }
    }
    best
}

/// One run of `body` for every object: spawn, warm up, then [`FRAMES`] timed frames.
fn bench_round(props: &str, body: &str) -> Duration {
    let src = format!(
        "local objs = {{}}\n\
         function start()\n  for i = 1, {OBJECTS} do objs[i] = spawn(Mesh.cube(), \"red\", {{ position = vec3(i, 0, 0){props} }}) end\nend\n\
         function update(dt)\n  for i = 1, #objs do\n    local o = objs[i]\n    {body}\n  end\nend\n"
    );
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir =
        std::env::temp_dir().join(format!("spark-bench-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.luau");
    std::fs::write(&path, &src).unwrap();
    let mut game = ScriptGame::new(path.clone()).hot_reload(false).timeout(None);
    let mut world = World::new();
    world.physics_mut().set_backend(Box::new(spark_physics::RapierBackend::new()));
    game.start(&mut world);
    run_frame(&mut game, &mut world, 1.0 / 60.0); // spawns
    run_frame(&mut game, &mut world, 1.0 / 60.0); // warm up
    let t = Instant::now();
    for _ in 0..FRAMES {
        run_frame(&mut game, &mut world, 1.0 / 60.0);
    }
    let per_frame = t.elapsed() / FRAMES as u32;
    assert!(game.error().is_none(), "{:?}", game.error());
    let _ = std::fs::remove_dir_all(&dir);
    per_frame
}

/// Print `t` (the best of one case's [`RUNS`] measurements, see [`bench_with`] and [`bench_cases`]) and assert it
/// is within [`HEADROOM`] times `measured_ms`.
///
/// `measured_ms` is the baseline recorded beside each case: measured on an AMD Ryzen 5 5500 (12 threads,
/// Windows 11, Rust 1.99.1) in release on 2026-12-08. A debug build is far slower than these release numbers,
/// so the budgets only mean something under `--release`.
fn check_budget(label: &str, t: Duration, measured_ms: f64) {
    if cfg!(debug_assertions) {
        // A debug build is an order of magnitude slower, so timing it says nothing about the budget. Say so out
        // loud instead of failing on a number the baseline does not describe; the release gate runs --release.
        println!("BENCH {label:<32} skipped in a debug build: the budgets are release numbers, run with --release");
        return;
    }
    let ms = t.as_secs_f64() * 1000.0;
    let budget_ms = measured_ms * HEADROOM;
    println!("BENCH {label:<32} {ms:>9.3} ms/frame ({OBJECTS} objects)");
    assert!(
        ms <= budget_ms,
        "{label}: {ms:.3} ms/frame is over the {budget_ms:.3} ms budget ({HEADROOM}x the {measured_ms:.3} ms measured on the gate machine)"
    );
}

#[test]
#[ignore = "benchmark: run in release mode with --ignored --nocapture"]
fn object_field_access_per_frame() {
    // (label, Luau body, measured ms/frame). Measured on an AMD Ryzen 5 5500 (12 threads, Windows 11,
    // Rust 1.99.1) in release on 2026-12-08, quiet box, best of RUNS runs of FRAMES frames.
    // Across four sessions, blend ranged from 9.699 to 16.449 ms and double_sided from 4.921 to 9.024 ms.
    let cases = [
        ("position read+write", "local p = o.position\n    o.position = p", 4.872),
        ("position read+write (new vec)", "local p = o.position\n    o.position = vec3(p.x + 0.001, p.y, p.z)", 7.216),
        ("rotation read+write", "local r = o.rotation\n    o.rotation = r", 5.852),
        ("scale read+write", "local s = o.scale\n    o.scale = s", 6.902),
        ("name read+write", "local n = o.name\n    o.name = n", 9.064),
        ("visible read+write", "local v = o.visible\n    o.visible = v", 4.751),
        ("x read+write", "o.x = o.x + 0.001", 4.922),
        ("color read+write", "local c = o.color\n    o.color = c", 10.105),
        ("metallic read+write", "local m = o.metallic\n    o.metallic = m", 4.954),
        ("blend read+write", "local b = o.blend\n    o.blend = b", 9.699),
        ("double_sided read+write", "local d = o.double_sided\n    o.double_sided = d", 4.921),
    ];
    let bodies: Vec<&str> = cases.iter().map(|(_, body, _)| *body).collect();
    for ((label, _, measured), t) in cases.iter().zip(bench_cases("", &bodies)) {
        check_budget(label, t, *measured);
    }
}

/// Body scalars of C-9: `velocity` read+write on bodies (static bodies, so the physics step stays out of the numbers).
#[test]
#[ignore = "benchmark: run in release mode with --ignored --nocapture"]
fn body_field_access_per_frame() {
    // (label, Luau body, measured ms/frame). Measured on an AMD Ryzen 5 5500 (12 threads, Windows 11,
    // Rust 1.99.1) in release on 2026-12-08, quiet box, best of RUNS runs of FRAMES frames.
    // Across four sessions, sensor ranged from 9.078 to 14.827 ms.
    let cases = [
        ("control: x on static bodies", "o.x = o.x + 0.001", 12.094),
        ("body velocity read+write", "local v = o.velocity\n    o.velocity = v", 12.110),
        ("body mass read+write", "local m = o.mass\n    o.mass = m", 9.908),
        ("body sensor read+write", "local s = o.sensor\n    o.sensor = s", 9.078),
    ];
    let bodies: Vec<&str> = cases.iter().map(|(_, body, _)| *body).collect();
    for ((label, _, measured), t) in cases.iter().zip(bench_cases(", body = \"static\"", &bodies)) {
        check_budget(label, t, *measured);
    }
}

/// Light fields of C-9: `obj.light.intensity` read+write.
#[test]
#[ignore = "benchmark: run in release mode with --ignored --nocapture"]
fn light_field_access_per_frame() {
    // Measured 13.683 ms on an AMD Ryzen 5 5500 (12 threads, Windows 11, Rust 1.99.1) in release on
    // 2026-12-08, quiet box, best of RUNS runs of FRAMES frames. Four sessions ranged from 13.683 to 21.069 ms.
    let t = bench_with(", light = \"point\"", "local l = o.light\n    l.intensity = l.intensity");
    check_budget("light intensity read+write", t, 13.683);
}
