"""Regressions for conditions that must block desktop acceptance."""

import contextlib
import io
import json
import os
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import playcheck
import verify


class VerifyTests(unittest.TestCase):
    def test_short_package_exports_head_and_keeps_failure_out_of_release_evidence(self):
        sha = "a" * 40
        with (tempfile.TemporaryDirectory() as tmp,
              patch.object(verify, "ROOT", Path(tmp)), patch.object(verify, "TARGET", Path(tmp)),
              patch.object(verify, "GATE_ROOT", Path(tmp)), patch.object(verify, "head_sha", return_value=sha),
              patch.object(verify, "snapshot_root") as export, patch.object(subprocess, "run") as child,
              patch.object(sys, "argv", ["playcheck", "--package", "--jobs", "2"]),
              contextlib.redirect_stdout(io.StringIO())):
            root = Path(tmp)
            tree = root / "export"
            tree.mkdir()
            (tree / verify.SNAPSHOT).write_text(sha, encoding="ascii")
            export.return_value.__enter__.return_value = tree
            child.return_value.returncode = 1
            self.assertEqual(playcheck.main(), 1)
            export.assert_called_once_with(sha)
            args, kwargs = child.call_args
            self.assertIn(tree / "tools/playcheck.py", args[0])
            self.assertEqual(kwargs["cwd"], tree)
            self.assertEqual(kwargs["env"]["SPARK_GATE_DIGEST"], verify.source_digest(tree))
            self.assertNotIn("SPARK_BLESS", kwargs["env"])
            with (patch.object(verify, "ROOT", tree), patch.dict(os.environ, kwargs["env"]),
                  patch.object(verify, "build_archive", side_effect=AssertionError("built without any examples"))):
                self.assertEqual(playcheck.main(), 1)
            report, = root.glob("playcheck-*/report.json")
            result = json.loads(report.read_bytes())
            self.assertEqual(result["mode"], "desktop-playcheck")
            self.assertEqual(result["sha"], sha)
            self.assertTrue(result["completed"])
            self.assertFalse(result["passed"] or result["release_evidence"] or result["independent_host_confirmed"])
            self.assertFalse((root / "release-gate").exists())

    def test_playcheck_discovers_nested_games_without_merging_equal_names(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(verify, "ROOT", Path(tmp)):
            examples = verify.ROOT / "examples"
            work = verify.ROOT / "work"
            games = [Path("fountain"), Path("showcase/fountain")]
            for name in [*games, Path("other")]:
                game = examples / name
                (game / "tests").mkdir(parents=True)
                (game / "main.luau").write_text(name.as_posix(), encoding="utf-8")
                script = "release_play.luau" if name in games else "unrelated.luau"
                (game / "tests" / script).touch()
            self.assertEqual(playcheck.gameplay_projects(examples), games)
            route = {"test": "tests/release_play.luau", "ok": True}
            result = json.dumps({"tests": [route], "passed": 1, "failed": 0, "ok": True})
            with patch.object(verify, "run", return_value=result):
                for name in games:
                    self.assertEqual(playcheck.gameplay("spark", name, work, {}), route)
            for name in games:
                copied = work / "games" / name / "main.luau"
                self.assertEqual(copied.read_text(encoding="utf-8"), name.as_posix())

    def test_playcheck_requires_the_named_route_and_real_steady_frame_samples(self):
        work = Path("work")
        route = {"test": "tests/unrelated.luau", "ok": True}
        with (patch.object(verify, "run") as run, patch.object(verify, "copy_example"),
              patch.object(verify, "game_sources", return_value={"game": Path("game")})):
            run.return_value = json.dumps({"tests": [route], "passed": 1, "failed": 0, "ok": True})
            with self.assertRaisesRegex(ValueError, "release_play"):
                playcheck.gameplay("spark", Path("game"), work, {})
            bench = {"frames": 90, "warmup_frames": 10, "total_frames": 100, "width": 480, "height": 270,
                     "gpu": "hardware", "frame_ms": {"p50": 8, "p95": 12, "p99": 14}, "steady_frames_over_60hz_budget": 1}
            for change in ({"frames": 0}, {"steady_frames_over_60hz_budget": 91}, {"frame_ms": {"p95": 0}}):
                run.return_value = json.dumps({"command": "bench", "ok": True, "bench": {**bench, **change}})
                with self.assertRaises(ValueError):
                    playcheck.frame_times("spark", work, {"WGPU_BACKEND": "vulkan"})

    def test_installed_declarations_must_match_source_bytes_and_the_complete_embedded_api(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(verify, "ROOT", Path(tmp)):
            game = Path(tmp) / "game-scene"
            path = game / "docs/spark.d.luau"
            path.parent.mkdir(parents=True)
            path.write_bytes(b"declare value: number\n")
            expected = verify.checksum(path)
            clean = {"command": "api compat", "ok": True, "exit_code": 0, "added": [], "breaking": [], "review": []}
            # No source checkout: use just the digest from the kit. An old CLI might still exit 0.
            with patch.object(verify, "run", return_value=json.dumps(clean)) as run:
                def check():
                    return verify.installed_declarations("spark", game, Path(tmp), {}, expected)
                self.assertEqual(check()["sha256"], expected)
                run.return_value = json.dumps({**clean, "added": [{"name": "missing_from_game"}]})
                with self.assertRaisesRegex(ValueError, "embedded Luau"):
                    check()
                path.write_bytes(b"declare value: number?\n")
                run.reset_mock()
                with self.assertRaisesRegex(ValueError, "differs from the candidate"):
                    check()
                run.assert_not_called()

    def test_second_machine_kit_keeps_provenance_and_rejects_another_archive_before_installing(self):
        source = SimpleNamespace(report={"sha": "a" * 40, "mode": "desktop-external"})
        with (tempfile.TemporaryDirectory() as tmp, patch.object(verify, "RELEASE", Path(tmp)),
              patch.object(verify, "local_platform", return_value=("test-host", {"archive": "player.zip"})),
              patch.object(verify, "install_archive", side_effect=AssertionError("ran an unverified installer")),
              patch.object(verify, "head_sha", side_effect=AssertionError("required Git in the install kit"))):
            root = Path(tmp)
            for name in verify.FILES[:2]:
                (root / name).write_bytes(name.encode())
            archive = root / "player.zip"
            archive.write_bytes(b"selected release archive")
            kit = verify.make_install_kit(archive, source)
            with verify.zipfile.ZipFile(root / kit["file"]) as bundle:
                self.assertIn("tools/verify.py", bundle.namelist())
                self.assertIn("tests/fixtures/games/3d/open-world/world/world.toml", bundle.namelist())
                self.assertTrue(any(name.startswith("tests/fixtures/games/3d/open-world/world/cell_") for name in bundle.namelist()))
                self.assertFalse(any("/tests/" in name or "/.spark/" in name for name in bundle.namelist()))
                self.assertNotIn("tools/bench/bench.py", bundle.namelist())
                manifest = bundle.read("candidate.json")
                self.assertEqual(json.loads(manifest)["luau_declarations_sha256"], verify.checksum(verify.ROOT / "docs/spark.d.luau"))
                (root / "candidate.json").write_bytes(manifest)
            archive.write_bytes(b"different build")
            with patch.object(verify, "ROOT", root), contextlib.chdir(root), contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(verify.install_smoke(archive), 1)
            receipt, = root.glob("spark-install-receipt-*/report.json")
            result = json.loads(receipt.read_text(encoding="utf-8"))
            self.assertEqual(result["source_mode"], "desktop-external")
            self.assertEqual(result["mode"], "install-smoke")
            self.assertTrue(result["completed"])
            self.assertFalse(result["passed"] or result["independent_host_confirmed"] or result["self_contained"])
            self.assertIn("installer not run", result["checks"][0]["detail"])

    def test_isolated_profile_cannot_trigger_windows_python_provisioning(self):
        inherited = {"SYSTEMROOT": "C:/Windows", "PYTHON_MANAGER_AUTOMATIC_INSTALL": "true",
                     "PYTHONHOME": "user-runtime", "PYTHONPATH": "user-imports", "OPENAI_API_KEY": "not-a-secret",
                     "ANTHROPIC_API_KEY": "not-a-key", "ANTHROPIC_AUTH_TOKEN": "not-a-token"}
        with (tempfile.TemporaryDirectory() as tmp, patch.object(verify, "WINDOWS", True),
              patch.dict(os.environ, inherited), patch.object(verify.shutil, "which", return_value=None)):
            isolated = verify.artifact_env(Path(tmp))
            self.assertEqual(isolated["LOCALAPPDATA"], str(Path(tmp) / "profile" / "LOCALAPPDATA"))
            self.assertEqual(isolated["PYTHON_MANAGER_AUTOMATIC_INSTALL"], "false")
            self.assertFalse({"PYTHONHOME", "PYTHONPATH", "OPENAI_API_KEY",
                              "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"} & isolated.keys())
            self.assertEqual(os.environ["PYTHON_MANAGER_AUTOMATIC_INSTALL"], "true")

    def test_preflight_plugins_require_the_actual_pin_and_an_existing_lock(self):
        cargo = ("cargo", "+pinned")
        with (tempfile.TemporaryDirectory() as tmp, patch.object(verify, "ROOT", Path(tmp)),
              patch.object(verify, "run") as run):
            with self.assertRaisesRegex(ValueError, "Cargo.lock"):
                verify.check_dependency_tool(cargo, "audit", {})
            run.assert_not_called()
            lock, policy = Path(tmp) / "Cargo.lock", Path(tmp) / "deny.toml"
            lock.touch()
            policy.touch()
            run.side_effect = ValueError("no such command")
            with self.assertRaisesRegex(ValueError, "install-tools"):
                verify.check_dependency_tool(cargo, "audit", {})
            run.side_effect = None
            for name in ("audit", "deny"):
                tool = "cargo-" + name
                run.reset_mock()
                run.return_value = tool + " 0.0.0"
                with self.assertRaisesRegex(ValueError, "install-tools"):
                    verify.check_dependency_tool(cargo, name, {})
                self.assertEqual(run.call_count, 1)
                self.assertEqual(run.call_args.args, (*cargo, name, "--version"))
                run.return_value = f"{tool} {verify.MATRIX['dependency_tools'][tool]}"
                verify.check_dependency_tool(cargo, name, {})
                flags = (("--file", lock) if name == "audit" else
                         ("--locked", "--config", policy, "check", "--hide-inclusion-graph",
                          "advisories", "licenses", "bans", "sources"))
                self.assertEqual(run.call_args.args, (*cargo, name, *flags))

    def test_preflight_msrv_uses_a_private_target_on_success_and_failure(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(verify, "TARGET", Path(tmp)):
            previous = Path(tmp) / "msrv-editor"
            previous.mkdir()
            marker = previous / "keep"
            marker.touch()
            args = ("spark-editor", "1.95.0", ("--features", "gui"), ("-j", "2"), {})
            with patch.object(verify, "run") as run:
                verify.check_msrv(*args)
                self.assertEqual(run.call_args.args, ("rustup", "run", "1.95.0", "cargo", "check", "--locked",
                                                     "-p", "spark-editor", "--features", "gui", "-j", "2"))
                self.assertNotEqual(Path(run.call_args.kwargs["env"]["CARGO_TARGET_DIR"]), previous)
                run.side_effect = ValueError("toolchain missing")
                with self.assertRaisesRegex(ValueError, "toolchain missing"):
                    verify.check_msrv(*args)
                self.assertEqual(run.call_count, 2)
            self.assertEqual(list(Path(tmp).iterdir()), [previous])
            self.assertTrue(marker.exists())

    def test_external_inputs_never_publish_the_ordinary_report_or_stage_changed_evaluator_code(self):
        import hashlib
        import zipfile

        def pin(name, data):
            return hashlib.sha256(name.encode() + b"\0" + hashlib.sha256(data).digest()).hexdigest()

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            work, bench, out = root / "candidate", root / "bench", root / "out"
            work.mkdir()
            (work / "examples/game").mkdir(parents=True)
            bench.mkdir()
            (bench / "bench.py").write_bytes(b"edited")
            archive, name, data = root / "private.zip", "examples/game/tests/play.luau", b"-- game"
            with zipfile.ZipFile(archive, "w") as bundle:
                bundle.writestr(name, data)
            pins = {"scenarios_count": 1, "scenarios_sha256": pin(name, data), "bench_sha256": pin("bench.py", b"reviewed")}
            args = SimpleNamespace(bench_dir=bench, scenario_pack=archive,
                                   scenario_sha256=hashlib.sha256(archive.read_bytes()).hexdigest())
            with (patch.object(verify, "ROOT", work), patch.object(verify, "DIST", out),
                  patch.object(verify, "head_sha", return_value="a" * 40), patch.object(verify, "run", return_value=""),
                  patch.dict(verify.MATRIX, {"external_fixtures": pins})):
                stage = root / "stage"
                gate = verify.Gate("desktop-external")
                with self.assertRaisesRegex(ValueError, "bench: names or bytes"):
                    verify.external_inputs(args, gate, stage)
                self.assertFalse(stage.exists())
                (bench / "bench.py").write_bytes(b"reviewed")
                verify.external_inputs(args, gate, stage)
                self.assertEqual((stage / name).read_bytes(), data)
                self.assertFalse((work / name).exists())
                self.assertFalse(gate.report["self_contained"])
                self.assertEqual(gate.save(), out / "external-fixtures/report.json")
                self.assertFalse((out / "report.json").exists())

                # Pins cover the historical ZIP, not the new path used in the disposable tree.
                moved = work / "tests/fixtures/games/3d/game"
                moved.parent.mkdir(parents=True)
                (work / "examples/game").rename(moved)
                with patch.dict(verify.MATRIX, {"example_aliases": {"game": "3d/game"}}):
                    verify.external_inputs(args, gate, root / "moved")
                    self.assertEqual((root / "moved/tests/fixtures/games/3d/game/tests/play.luau").read_bytes(), data)
                    self.assertFalse((root / "moved" / name).exists())
                    conflicting = work / "tests/scenarios/3d/game/play.luau"
                    conflicting.parent.mkdir(parents=True)
                    conflicting.touch()
                    with self.assertRaisesRegex(ValueError, "duplicate scenario"):
                        verify.external_inputs(args, gate, root / "conflict")
                    self.assertFalse((root / "conflict").exists())

    def test_repository_scenarios_are_overlaid_only_on_disposable_copies(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(verify, "ROOT", Path(tmp)):
            source = verify.ROOT / "examples/3d/relay"
            fixture = verify.ROOT / "tests/scenarios/3d/relay"
            project = verify.ROOT / "installed"
            source.mkdir(parents=True)
            (source / "main.luau").touch()
            (fixture / "nested").mkdir(parents=True)
            route = fixture / "release_play.luau"
            nested = fixture / "nested/release_play.luau"
            nested.touch()
            self.assertFalse(verify.has_release_scenario(source))
            route.write_bytes(b"-- real route")
            replay = fixture / "input.txt"
            replay.write_bytes(b"2 key down w\r\n")
            self.assertTrue(verify.has_release_scenario(source))
            self.assertEqual(verify.example_scenarios(source), [nested, route])
            verify.copy_example(source, project)
            self.assertFalse((source / "tests").exists())
            for path in (nested, route, replay):
                self.assertEqual((project / "tests" / path.relative_to(fixture)).read_bytes(), path.read_bytes())
            (source / "tests").mkdir()
            (source / "tests" / route.name).touch()
            with self.assertRaisesRegex(ValueError, "duplicate scenario"):
                verify.example_scenarios(source)

    def test_scenario_discovery_matches_recursive_spark_test_filters(self):
        with tempfile.TemporaryDirectory() as tmp:
            project = Path(tmp)
            tests = project / "tests"
            for name in ("ch1/play.luau", "ch1/_fixture.luau", ".setup.luau", "api.d.luau", "snapshots/old.luau",
                         "nested/snapshots/old.luau", "_helpers/x.luau", ".history/x.luau", "case.LUAU"):
                path = tests / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.touch()
            self.assertEqual(verify.scenarios(project), [tests / "ch1/play.luau"])

    def test_release_workspace_tests_cannot_be_filtered_by_the_job_count(self):
        with patch.object(verify, "run", return_value="test result: ok. 95 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out") as run:
            verify.release_workspace_tests(("cargo",), ("-j", "2"), {})
            self.assertEqual(run.call_args.args, ("cargo", "test", "--locked", "--release", "--workspace",
                                                 "-j", "2", "--", "--show-output"))
            with self.assertRaisesRegex(ValueError, "jobs"):
                verify.release_workspace_tests(("cargo",), "2", {})
            run.return_value = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 94 filtered out"
            with self.assertRaisesRegex(ValueError, "filtered"):
                verify.release_workspace_tests(("cargo",), ("-j", "2"), {})
            run.return_value = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"
            with self.assertRaisesRegex(ValueError, "no tests"):
                verify.release_workspace_tests(("cargo",), ("-j", "2"), {})

    def test_update_smoke_never_requests_a_package_update(self):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            spark = work / verify.FILES[0]
            for name in verify.FILES[:2]:
                (work / name).write_bytes(b"installed")
            error = "self-update is disabled in this preview"
            body = json.dumps({"command": "update", "ok": False, "exit_code": 1, "stderr": error})
            with patch.object(verify.subprocess, "run", side_effect=[
                subprocess.CompletedProcess([], 1, "", error),
                subprocess.CompletedProcess([], 1, body, ""),
            ]) as run:
                verify.check_preview_update(spark, work, {}, work / "test.zip")
                self.assertEqual([call.args[0] for call in run.call_args_list],
                                 [[spark, "update", "--self"], [spark, "update", "v0.1.0", "--json"]])

    def test_matrix_is_one_line_json_that_actions_can_expand(self):
        # A caller feeding this output to GitHub Actions' fromJSON needs one non-empty JSON line.
        out = subprocess.run(
            [sys.executable, "-B", str(verify.TOOLS / "verify.py"), "--matrix"],
            capture_output=True, text=True, check=True,
        ).stdout
        self.assertEqual(out.count("\n"), 1, "the matrix must be a single line")
        matrix = json.loads(out)
        self.assertTrue(matrix["include"], "an empty matrix would skip the desktop gate")
        for entry in matrix["include"]:
            for key in ("name", "os", "arch", "runner", "archive"):
                self.assertIn(key, entry)
            self.assertTrue(entry["runner"], entry)

    def test_named_routes_and_golden_owners_survive_curated_examples(self):
        catalog = {"games": {"beginner/ferry": "first scene"}, "rust": {"3d/lab": "lab"},
                   "fixture_routes": ["graphics/playground"], "support": {"3d/world": "packed streaming"}}
        matrix = {"catalog": catalog, "checks": {"scenarios_min": 2}, "goldens": {"graphics/playground": "playground"}}
        with (tempfile.TemporaryDirectory() as tmp, patch.object(verify, "ROOT", Path(tmp)),
              patch.dict(verify.MATRIX, matrix)):
            root = verify.ROOT
            examples, fixtures = root / "examples", root / "tests/fixtures/games"
            game, control = examples / "beginner/ferry", fixtures / "graphics/playground"
            for project in (game, control, fixtures / "3d/world"):
                project.mkdir(parents=True)
                (project / "main.luau").touch()
            (game / "game.toml").touch()
            (game / "README.md").touch()
            rust = examples / "3d/lab"
            (rust / "src").mkdir(parents=True)
            (rust / "src/main.rs").touch()
            (rust / "README.md").touch()
            (rust / "Cargo.toml").write_text('[package]\nname = "lab"\n')
            (root / "Cargo.toml").write_text('[workspace]\nmembers = ["examples/3d/lab"]\n')
            golden = root / "tests/golden/playground.png"
            golden.parent.mkdir()
            golden.touch()
            route = root / "tests/scenarios/beginner/ferry/release_play.luau"
            reference = root / "tests/scenarios/graphics/playground/release_play.luau"
            for script in (route, reference):
                script.parent.mkdir(parents=True)
                script.write_bytes(b"-- reviewed route")
            self.assertEqual(verify.source_catalog(), {"examples": 1, "rust": 1, "fixtures": 2, "scenarios": 2, "goldens": 1})
            self.assertEqual(playcheck.gameplay_projects(examples), [Path("beginner/ferry"), Path("graphics/playground")])
            staged = root / "stage"
            verify.copy_example(control, staged)
            self.assertEqual((staged / "tests/release_play.luau").read_bytes(), reference.read_bytes())
            verify.check_catalog()

            # An unrelated test preserves the total but must not replace a missing named route.
            for lost in (reference, route):
                other = lost.with_name("another.luau")
                lost.rename(other)
                with self.assertRaisesRegex(ValueError, "coverage regression.*scenarios"):
                    verify.check_catalog()
                other.rename(lost)
            orphan = root / "tests/scenarios/3d/missing/play.luau"
            orphan.parent.mkdir(parents=True)
            orphan.touch()
            with self.assertRaisesRegex(ValueError, "scenarios without an example"):
                verify.check_catalog()
            orphan.unlink()
            twin = examples / "graphics/playground"
            twin.mkdir(parents=True)
            (twin / "main.luau").touch()
            with self.assertRaisesRegex(ValueError, "duplicate project"):
                verify.check_catalog()
            (twin / "main.luau").unlink()
            (rust / "Cargo.toml").write_text('[package]\nname = "another"\n')
            with self.assertRaisesRegex(ValueError, "Rust workspace example"):
                verify.check_catalog()
            (rust / "Cargo.toml").write_text('[package]\nname = "lab"\n')
            golden.unlink()
            with self.assertRaisesRegex(ValueError, "missing.*playground"):
                verify.source_catalog()
            with self.assertRaisesRegex(ValueError, "missing.*playground"):
                verify.check_catalog()

    def test_flat_starter_does_not_absorb_fixture_routes_or_mask_orphans(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(verify, "ROOT", Path(tmp)):
            root, examples = verify.ROOT, verify.ROOT / "examples"
            starter, demo = examples / "2d", root / "tests/fixtures/games/2d/ferry"
            for project, route in ((starter, "starters/2d"), (demo, "2d/ferry")):
                project.mkdir(parents=True)
                (project / "main.luau").touch()
                script = root / "tests/scenarios" / route / "release_play.luau"
                script.parent.mkdir(parents=True)
                script.write_text(route, encoding="utf-8")
            self.assertEqual(playcheck.gameplay_projects(examples), [Path("2d"), Path("2d/ferry")])
            for name, source in verify.game_sources(examples).items():
                slot = verify.project_slot(name)
                dest = root / "stage" / slot
                verify.copy_example(source, dest)
                self.assertEqual(verify.scenarios(dest), [dest / "tests/release_play.luau"])
                self.assertEqual(verify.scenarios(dest)[0].read_text(), slot.as_posix())
            self.assertFalse((root / "stage/starters/2d/ferry").exists())

    def test_examples_are_found_even_without_a_baseline_entry(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            project = root / "showcase" / "new-demo"
            tests = project / "tests"
            tests.mkdir(parents=True)
            (project / "main.luau").touch()
            scenario = tests / "smoke.luau"
            scenario.touch()
            self.assertEqual(verify.example_projects(root), ["showcase/new-demo"])
            self.assertEqual(verify.scenarios(project), [scenario])

    def test_child_inherits_empty_git_settings_after_environment_restore(self):
        with patch.dict(os.environ, {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "spark.test", "GIT_CONFIG_VALUE_0": ""}):
            with patch.dict(os.environ, {"SPARK_TEST": "1"}):
                pass
            self.assertEqual(verify.run("git", "config", "--get", "spark.test", capture=True), "")

    def test_checksums_end_with_lf_so_sha256sum_accepts_them(self):
        """The publish job verifies these on Linux; a CRLF line leaves a trailing \\r in the name."""
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            root, release = tmp / "root", tmp / "release"
            root.mkdir()
            release.mkdir()
            for name in [*verify.FILES[2:], "install.ps1", "install.sh"]:
                (root / name).write_bytes(b"x")
            for name in verify.FILES[:2]:
                (release / name).write_bytes(b"bin")
            archive = tmp / "spark-test.zip"
            revision = "a" * 40
            with patch.object(verify, "ROOT", root), patch.object(verify, "RELEASE", release):
                for windows in (True, False):
                    with patch.object(verify, "WINDOWS", windows):
                        digest = verify.make_archive(archive, revision)
                        docs = verify.archive_documents(archive, revision)
                        self.assertEqual(docs["LICENSE"], b"x")
                        self.assertEqual(docs["THIRD_PARTY_LICENSES.md"], b"x")
                        self.assertTrue(docs["README.md"].endswith(verify.source_line(revision)))
                        with self.assertRaisesRegex(ValueError, "source link"):
                            verify.archive_documents(archive, "b" * 40)
                        with self.assertRaisesRegex(ValueError, "commit"):
                            verify.make_archive(tmp / "invalid", "main")
                        os.utime(release / verify.FILES[0], (315532800, 315532800))
                        self.assertEqual(digest, verify.make_archive(tmp / "copy", revision))
                        verify.extract_installer(archive, tmp)
                        self.assertEqual((tmp / ("install.ps1" if windows else "install.sh")).read_bytes(), b"x")
            data = archive.with_name(archive.name + ".sha256").read_bytes()
            self.assertNotIn(b"\r", data, "a CRLF checksum breaks sha256sum -c on the Linux publish job")
            self.assertTrue(data.endswith(b"\n"))

    def test_unix_artifacts_run_on_the_cargo_volume_with_the_desktop_session(self):
        with tempfile.TemporaryDirectory() as tmp:
            target, home = Path(tmp) / "target", Path(tmp) / "home"
            target.mkdir()
            home.mkdir()
            cookie = home / ".Xauthority"
            env = {"HOME": str(home), "DISPLAY": ":1"}
            with (patch.object(verify, "WINDOWS", False), patch.object(verify, "TARGET", target),
                  patch.object(sys, "platform", "linux"), patch.dict(os.environ, env, clear=True),
                  patch.object(verify.shutil, "which", return_value=None), verify.artifact_workspace("smoke ") as tmpdir):
                work = Path(tmpdir)
                self.assertEqual(work.parent, target)
                self.assertNotIn("XAUTHORITY", verify.artifact_env(work))
                cookie.touch()
                isolated = verify.artifact_env(work)
                self.assertEqual(isolated["XAUTHORITY"], str(cookie))
                self.assertEqual(isolated["TMPDIR"], str(work))
                self.assertEqual(isolated["HOME"], str(work / "profile" / "HOME"))
                self.assertFalse((Path(isolated["HOME"]) / cookie.name).exists())
                os.environ["XAUTHORITY"] = "/session/custom"
                self.assertEqual(verify.artifact_env(work)["XAUTHORITY"], "/session/custom")

    def test_installer_cannot_mask_a_non_executable_unix_archive_entry(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(verify, "WINDOWS", False), patch.object(verify, "ROOT", Path(tmp)):
            archive = Path(tmp) / "spark-test.tar.gz"
            (Path(tmp) / "install.sh").write_bytes(b"x")
            names = [*verify.FILES[:2], "install.sh"]
            for missing_mode in names:
                with self.subTest(missing_mode=missing_mode):
                    with tarfile.open(archive, "w:gz") as bundle:
                        for name in names:
                            item = tarfile.TarInfo(name)
                            item.mode, item.size = (0o644 if name == missing_mode else 0o755), 1
                            bundle.addfile(item, io.BytesIO(b"x"))
                    with self.assertRaisesRegex(ValueError, "executable file named " + missing_mode):
                        verify.extract_installer(archive, Path(tmp))

    def test_scenario_tests_run_with_ci_so_a_missing_snapshot_fails(self):
        # Without --ci, spark test writes a missing snapshot and exits 0: the first run blesses
        # whatever the game happens to render. The gate must pass --ci.
        with tempfile.TemporaryDirectory() as tmp:
            project = Path(tmp) / "game"
            (project / "tests").mkdir(parents=True)
            (project / "main.luau").touch()
            (project / "tests" / "sequence.luau").touch()
            calls = []
            with patch.object(verify, "run", lambda *args, **kwargs: calls.append([str(a) for a in args])):
                verify.test_project("spark", project, Path(tmp), {})
            self.assertEqual(calls[0][:2], ["spark", "test"])
            self.assertIn("--ci", calls[0], "the gate must not let spark test write a snapshot")

    def test_unix_snapshot_requires_the_native_api_and_hardware(self):
        with (tempfile.TemporaryDirectory() as tmp, patch.object(verify, "ROOT", Path(tmp)),
              patch.object(verify.platform, "system") as system, patch.object(subprocess, "run") as run):
            work = Path(tmp)
            system.return_value = "Linux"
            self.assertIsNone(verify.unix_snapshot_backend(False), "keep working-tree diagnostics selectable")
            (work / verify.SNAPSHOT).touch()
            system.return_value = "Windows"
            self.assertIsNone(verify.unix_snapshot_backend(False), "Windows has its own matrix")
            for host, backend in (("Linux", "vulkan"), ("Darwin", "metal")):
                system.return_value = host
                self.assertIsNone(verify.unix_snapshot_backend(True), "public quick also exports HEAD")
                self.assertEqual(verify.unix_snapshot_backend(False), backend)
                gate = SimpleNamespace(report={})
                env = {"WGPU_BACKEND": backend}
                gpu = {"name": "gpu", "status": "ok", "backend": backend.title(), "detail": "test adapter"}
                for device in ("IntegratedGpu", "DiscreteGpu", "VirtualGpu", "Other", "Cpu", None):
                    adapter = {**gpu, "device_type": device}
                    run.return_value = SimpleNamespace(returncode=0, stdout=json.dumps({"checks": [adapter]}).encode())
                    if device in ("IntegratedGpu", "DiscreteGpu"):
                        verify.probe_gpu("spark", work, env, gate, backend, require_native=True)
                        self.assertEqual(gate.report["gpu"], gpu["detail"])
                    else:
                        with self.assertRaisesRegex(ValueError, "native snapshot requires"):
                            verify.probe_gpu("spark", work, env, gate, backend, require_native=True)
                    self.assertEqual(gate.report["graphics_adapters"][backend], adapter)

    def test_windows_snapshot_checks_device_type_on_each_requested_api(self):
        # Exercise the actual snapshot wiring but execute only the two doctor rows.
        with (tempfile.TemporaryDirectory() as tmp, patch.object(verify, "ROOT", Path(tmp)),
              patch.object(verify, "DIST", Path(tmp)), patch.object(verify, "WINDOWS", True),
              patch.object(verify.platform, "system", return_value="Windows"),
              patch.object(verify, "can_create_symlinks", return_value=True),
              patch.object(verify, "msrv_targets", return_value=()),
              patch.object(verify, "build_archive", return_value=(None, True)),
              patch.object(verify, "check_templates", return_value=Path(tmp)),
              patch.object(verify, "check_examples"), patch.object(subprocess, "run") as doctor,
              contextlib.redirect_stdout(io.StringIO())):
            (verify.ROOT / verify.SNAPSHOT).write_text("a" * 40, encoding="ascii")
            for devices in ({"vulkan": "DiscreteGpu", "dx12": "IntegratedGpu"},
                            {"vulkan": "VirtualGpu", "dx12": "DiscreteGpu"},
                            {"vulkan": "IntegratedGpu", "dx12": "Cpu"},
                            {"vulkan": "DiscreteGpu", "dx12": None}, {"default": "Other"}):
                with self.subTest(devices=devices):
                    gate = verify.Gate("desktop")

                    def only_adapters(name, action, **kwargs):
                        if name.endswith("GPU adapter"):
                            return verify.Gate.check(gate, name, action, **kwargs)
                        return True

                    def probe(cmd, *, env, **kwargs):
                        self.assertEqual(cmd[1:], ["doctor", "--json"])
                        key = env.get("WGPU_BACKEND", "default")
                        gpu = {"name": "gpu", "status": "ok", "backend": key, "detail": "test adapter"}
                        if devices[key] is not None:
                            gpu["device_type"] = devices[key]
                        return subprocess.CompletedProcess(cmd, 0, json.dumps({"checks": [gpu]}).encode())

                    doctor.side_effect = probe
                    gate.check = only_adapters
                    args = SimpleNamespace(quick=False, jobs=1, windows_graphics="dx12" in devices)
                    expected = [d in ("IntegratedGpu", "DiscreteGpu") for d in devices.values()]
                    self.assertEqual(verify.verify_candidate(args, gate, verify.ROOT), int(not all(expected)))
                    self.assertEqual([row["status"] == "passed" for row in gate.report["checks"]], expected)
                    self.assertEqual({k: v.get("device_type") for k, v in gate.report["graphics_adapters"].items()}, devices)

    def test_second_desktop_keeps_verified_bytes_but_rejects_virtual_rendering(self):
        with (tempfile.TemporaryDirectory() as tmp, contextlib.chdir(tmp),
              patch.object(verify, "ROOT", Path(tmp)), patch.object(verify, "artifact_env", return_value={}),
              patch.object(verify, "local_platform", return_value=("windows-x64", {"archive": "spark.zip"})),
              patch.object(verify, "install_archive", return_value=None),
              patch.object(verify, "check_templates", return_value=Path(tmp)),
              patch.object(verify, "run", return_value=None),
              patch.object(verify, "pack_and_launch", return_value=None),
              patch.object(verify, "pack_and_restart_save_demo", return_value=None) as save,
              patch.object(verify, "pack_and_stream_world", return_value=None) as stream,
              patch.object(subprocess, "run") as doctor, contextlib.redirect_stdout(io.StringIO())):
            archive = Path(tmp) / "spark.zip"
            archive.write_bytes(b"selected release archive")
            (Path(tmp) / "game.toml").touch()
            candidate = {"format": 2, "platform": "windows-x64", "sha": "a" * 40, "source_mode": "desktop",
                         "archive_sha256": verify.checksum(archive), "luau_declarations_sha256": "b" * 64,
                         "binaries": {name: "c" * 64 for name in verify.FILES[:2]}}
            (Path(tmp) / "candidate.json").write_text(json.dumps(candidate), encoding="utf-8")
            for device, accepted in (("VirtualGpu", False), ("IntegratedGpu", True)):
                dest = Path(tmp) / device
                dest.mkdir()
                gpu = {"name": "gpu", "status": "ok", "backend": "Vulkan", "device_type": device, "detail": "display"}
                doctor.return_value = subprocess.CompletedProcess([], 0, json.dumps({"checks": [gpu]}).encode())
                with (contextlib.chdir(dest), patch.object(sys, "argv", ["verify", "--check-archive", str(archive)])):
                    self.assertEqual(verify.main(), int(not accepted))
                receipt, = dest.glob("spark-install-receipt-*/report.json")
                result = json.loads(receipt.read_bytes())
                self.assertFalse(result["independent_host_confirmed"] or result["release_evidence"])
                self.assertEqual(result["passed"], accepted)
                self.assertEqual(result["gpu"], "display")
                self.assertEqual(result["graphics_adapters"]["default"], gpu)
                checks = {row["name"]: row["status"] for row in result["checks"]}
                self.assertEqual(checks["archive digest"], "passed")
                self.assertEqual(checks["shipped installer, identity and binary hashes"], "passed")
                self.assertEqual(checks["GPU adapter"], "passed" if accepted else "failed")
                self.assertEqual(checks["installed editor opens and renders a project"], "passed" if accepted else "skipped")
                self.assertEqual(save.called, accepted)
                self.assertEqual(stream.called, accepted)

    def test_backend_matrix_refuses_fallback_and_mismatched_comparison(self):
        gpu = {"name": "gpu", "status": "ok", "backend": "Vulkan", "detail": "test adapter"}
        gate = SimpleNamespace(report={})
        thresholds = verify.MATRIX["checks"]
        comparison = {"command": "golden", "ok": True, "exit_code": 0, "bad_fraction": 0.0, "mean_error": 0.0,
                      "tolerance": thresholds["golden_tolerance"], "max_bad": thresholds["golden_max_bad"]}
        with tempfile.TemporaryDirectory() as tmp, patch.object(subprocess, "run") as run:
            work = Path(tmp)
            run.return_value = SimpleNamespace(returncode=0, stdout=json.dumps({"checks": [gpu]}).encode())
            with self.assertRaisesRegex(ValueError, "expected the requested GPU API"):
                verify.probe_gpu("spark", work, {"WGPU_BACKEND": "dx12"}, gate, "dx12")
            baseline = work / "reference.png"
            baseline.write_bytes(b"fixture")
            source = work / "source"
            (source / "screenshots").mkdir(parents=True)
            (source / "main.luau").write_bytes(b"example")
            (source / "screenshots/golden-current.png").write_bytes(b"stale")
            run.return_value = SimpleNamespace(returncode=0, stdout=json.dumps(comparison).encode())
            with self.assertRaisesRegex(ValueError, "required file missing"):
                verify.compare_golden("spark", work, {}, source, baseline)

            def render(args, **kwargs):
                current = args[2] / "screenshots/golden-current.png"
                current.parent.mkdir()
                current.write_bytes(b"fresh")
                return SimpleNamespace(returncode=0, stdout=json.dumps(comparison).encode())

            run.side_effect = render
            result = verify.compare_golden("spark", work, {"WGPU_BACKEND": "dx12"}, source, baseline)
            self.assertEqual(result["reference_sha256"], verify.checksum(baseline))
            self.assertNotEqual(result["image_sha256"], result["reference_sha256"])
            run.side_effect = None
            for i, changes in enumerate(({"bad_fraction": 0.5}, {"mean_error": 0.5}, {"updated": True}, {"tolerance": 1.0})):
                run.return_value.stdout = json.dumps({**comparison, **changes}).encode()
                with self.assertRaisesRegex(ValueError, "golden mismatch"):
                    verify.compare_golden("spark", work / str(i), {}, source, baseline)

    def test_a_gpu_run_below_the_baseline_is_not_a_pass(self):
        baseline = verify.gpu_minimum()
        self.assertGreater(baseline, 1, "a baseline of one test cannot tell a skip from a pass")
        with self.assertRaisesRegex(ValueError, "reached a GPU adapter"):
            verify.gpu_reached(baseline - 1)
        self.assertIn(str(baseline), verify.gpu_reached(baseline))

    def test_workspace_tests_fail_when_every_gpu_test_skipped(self):
        # The old step returned the prose "no renderer test found a GPU adapter" as a PASS.
        with patch.object(verify, "run", lambda *args, **kwargs: "test result: ok. 63 passed"):
            with self.assertRaisesRegex(ValueError, "GPU adapter"):
                verify.workspace_tests(("cargo",), ("-j", "2"), {})

    def test_measurement_budget_step_refuses_an_empty_ignored_run(self):
        with patch.object(verify, "run", lambda *args, **kwargs: "test result: ok. 0 passed; 0 failed"):
            with self.assertRaisesRegex(ValueError, "no measurement test ran"):
                verify.measurement_budgets(("cargo",), ("-j", "2"), {})

    def test_snapshot_marker_is_immutable_evidence_for_its_commit(self):
        with tempfile.TemporaryDirectory() as tmp:
            marker = Path(tmp) / verify.SNAPSHOT
            marker.write_text("a" * 40 + "\n", encoding="ascii")
            (Path(tmp) / "source").write_bytes(b"candidate")
            with patch.object(verify, "ROOT", Path(tmp)), patch.dict(os.environ, {"SPARK_GATE_DIGEST": verify.source_digest(Path(tmp))}):
                self.assertEqual(verify.head_sha(), "a" * 40)
                self.assertIn("immutable snapshot", verify.clean("a" * 40))
                with self.assertRaisesRegex(ValueError, "does not name HEAD"):
                    verify.clean("b" * 40)
                (Path(tmp) / "source").write_bytes(b"modified")
                with self.assertRaisesRegex(ValueError, "tree changed"):
                    verify.clean("a" * 40)

    def test_failed_archive_cannot_upload_a_previous_success_as_current(self):
        with (tempfile.TemporaryDirectory() as tmp,
              patch.object(verify, "ROOT", Path(tmp)), patch.object(verify, "DIST", Path(tmp)),
              patch.object(verify, "head_sha", return_value="b" * 40), patch.object(verify, "run", return_value=""),
              patch.object(verify, "snapshot_root", side_effect=OSError("cannot export"))):
            report = Path(tmp) / "report.json"
            report.write_text(json.dumps({"passed": True, "sha": "a" * 40}), encoding="utf-8")
            with self.assertRaisesRegex(OSError, "cannot export"):
                verify.verify(SimpleNamespace(snapshot=True))
            current = json.loads(report.read_text(encoding="utf-8"))
            self.assertEqual(current["sha"], "b" * 40)
            self.assertFalse(current["passed"] or current["completed"])

    def test_public_quick_exports_head_and_never_replaces_acceptance(self):
        args = SimpleNamespace(quick=True, snapshot=False, public=True, jobs=1)
        with (tempfile.TemporaryDirectory() as tmp,
              patch.object(verify, "ROOT", Path(tmp) / "tree"), patch.object(verify, "DIST", Path(tmp) / "out"),
              patch.object(verify, "run", return_value=""), patch.object(verify, "head_sha", return_value="a" * 40),
              patch.object(verify, "snapshot_root") as export, patch.object(subprocess, "run") as child):
            verify.ROOT.mkdir()
            export.return_value.__enter__.return_value = verify.ROOT
            child.return_value.returncode = 0
            self.assertEqual(verify.verify(args), 0)
            export.assert_called_once_with("a" * 40)
            command = child.call_args.args[0]
            self.assertIn("--quick", command)
            self.assertIn("--public", command)
            pending = json.loads((verify.DIST / "public/verify-quick.json").read_bytes())
            self.assertFalse(pending["completed"] or pending["passed"] or pending["release_evidence"])
            self.assertEqual(pending["mode"], "quick-public")
            self.assertFalse((verify.DIST / "verify-quick.json").exists())
            self.assertFalse((verify.DIST / "report.json").exists())

    def test_public_arguments_never_authorize_private_inputs(self):
        for extra in ([], ["--snapshot", "--scenario-pack", "input.zip"], ["--quick", "--bench-dir", "tools"],
                      ["--snapshot", "--private-inputs", "private", "--private-sha256", "0" * 64]):
            with (self.subTest(extra=extra), patch.object(sys, "argv", ["verify", "--public", *extra]),
                  contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as failure):
                verify.main()
            self.assertEqual(failure.exception.code, 2)

    def test_cached_analyzer_is_platform_specific_and_checked_against_the_zip(self):
        with (tempfile.TemporaryDirectory() as tmp, patch.object(verify, "GATE_ROOT", Path(tmp)),
              patch.object(verify, "WINDOWS", False), patch.object(verify, "local_platform") as host,
              patch.object(verify.urllib.request, "urlopen", side_effect=AssertionError("unexpected download")),
              patch.object(verify, "run", return_value="1.0") as run):
            cache = Path(tmp) / "tools/luau-lsp-1.0"
            cache.mkdir(parents=True)
            spec = {"version": "1.0"}
            with patch.dict(verify.MATRIX["analysis_tools"], {"luau-lsp": spec}):
                for platform in ("linux-x64", "macos-arm64"):
                    host.return_value = (platform, None)
                    archive = cache / f"{platform}.zip"
                    member = "luau-lsp" if platform == "linux-x64" else "bin/luau-lsp"
                    with verify.zipfile.ZipFile(archive, "w") as bundle:
                        bundle.writestr(member, platform)
                    spec[platform] = {"asset": archive.name, "sha256": verify.checksum(archive)}
                    exe = verify.analysis_tool()
                    self.assertEqual(exe.read_bytes(), platform.encode())
                    if os.name == "posix":
                        exe.chmod(0o644)
                        self.assertTrue(verify.analysis_tool().stat().st_mode & 0o100)
                    exe.write_bytes(b"stale")
                    self.assertEqual(verify.analysis_tool().read_bytes(), platform.encode())
                self.assertEqual((cache / "linux-x64/luau-lsp").read_bytes(), b"linux-x64")
                run.reset_mock()
                archive.write_bytes(b"bad")
                with self.assertRaisesRegex(ValueError, "checksum"):
                    verify.analysis_tool()
                run.assert_not_called()

    def test_default_jobs_keeps_a_16_gib_machine_at_two(self):
        # rust-lld died with os error 1455 at -j 4 on the 15.9 GiB gate machine.
        with patch.object(verify, "total_memory", lambda: 16 * 1024**3):
            self.assertEqual(verify.default_jobs(), 2)
        with patch.object(verify, "total_memory", lambda: 32 * 1024**3):
            self.assertEqual(verify.default_jobs(), 4)

    def test_goldens_stay_strict_enough_to_see_an_object_vanish(self):
        # 0.15 passed while 19,440 of 129,600 px (a 139x139 object) differed arbitrarily.
        checks = verify.MATRIX["checks"]
        self.assertLessEqual(checks["golden_max_bad"], 0.01, "a loose golden hides a missing object")
        self.assertLessEqual(checks["golden_tolerance"], 0.01)
        for target in verify.MATRIX["budgets"]["target"]:
            self.assertIn("package", target)
            self.assertIn("test", target)

    def test_unavailable_required_gpu_work_blocks_release(self):
        with (tempfile.TemporaryDirectory() as tmp, patch.object(verify, "DIST", Path(tmp)),
              contextlib.redirect_stdout(io.StringIO())):
            gate = verify.Gate("desktop")
            gate.check("golden", lambda: self.fail("GPU prerequisite failed"), needs="no graphics adapter")
            self.assertEqual(gate.finish(), 1)
            report = json.loads((verify.DIST / "report.json").read_text(encoding="utf-8"))
            self.assertFalse(report["passed"])
            self.assertEqual(report["checks"][0]["status"], "skipped")
            self.assertEqual(report["checks"][0]["detail"], "no graphics adapter")


if __name__ == "__main__":
    unittest.main()
