import argparse
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[2]
WINDOWS = sys.platform == "win32"
MODULE = ".dll" if WINDOWS else ".so"
EXE = ".exe" if WINDOWS else ""
TICK_NS = 1_000_000_000 // 64
FNV_OFFSET = 0xCBF29CE484222325
FNV_PRIME = 0x100000001B3
MASK64 = (1 << 64) - 1


def run(*args, **kwargs):
    return subprocess.run(args, cwd=ROOT, check=True, **kwargs)


def write(path: Path, text: str):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def ron_string(value: str) -> str:
    return json.dumps(value)


def fnv_bytes(h: int, data: bytes) -> int:
    for byte in data:
        h ^= byte
        h = (h * FNV_PRIME) & MASK64
    return h


def fnv_u64(h: int, value: int) -> int:
    return fnv_bytes(h, struct.pack("<Q", value))


def content_revision(root: Path) -> str:
    files = []
    for directory, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(name for name in dirnames if name not in ("target", ".git"))
        for name in sorted(filenames):
            path = Path(directory) / name
            if path.is_file():
                files.append((path.relative_to(root).as_posix(), path))
    files.sort(key=lambda item: item[0].encode("utf-8"))
    h = FNV_OFFSET
    h = fnv_u64(h, len(files))
    for relative, path in files:
        encoded = relative.encode("utf-8")
        h = fnv_u64(h, len(encoded))
        h = fnv_bytes(h, encoded)
        data = path.read_bytes()
        h = fnv_u64(h, len(data))
        h = fnv_bytes(h, data)
    return f"{h:016x}"


def input_event(kind: int, device: int, code: int, a: int, b: int) -> str:
    return (
        f"(kind: {kind}, device: {device}, code: {code}, a: {a}, b: {b})"
    )


def frame_ron(dt_ns: int, events=(), focus=None) -> str:
    fields = [f"dt_ns: {dt_ns}"]
    if focus is not None:
        fields.append(f"focus: Some({'true' if focus else 'false'})")
    if events:
        rendered = ", ".join(input_event(*event) for event in events)
        fields.append(f"input: [{rendered}]")
    return "(" + ", ".join(fields) + ")"


def write_replay(
    path: Path,
    project: Path,
    seed: int,
    mode: str,
    frames,
    *,
    stop_frames=None,
    stop_ticks=None,
    revision=None,
    diagnostics=True,
) -> Path:
    revision = revision or content_revision(project.parent)
    frames_text = ",\n        ".join(frames)
    stop_fields = []
    if stop_frames is not None:
        stop_fields.append(f"frames: Some({stop_frames})")
    if stop_ticks is not None:
        stop_fields.append(f"ticks: Some({stop_ticks})")
    stop_text = ", ".join(stop_fields)
    text = f"""(
    format_version: 1,
    project: {ron_string(project.as_posix())},
    content_revision: {ron_string(revision)},
    seed: {seed},
    mode: {mode},
    diagnostics: {"true" if diagnostics else "false"},
    stop: ({stop_text}),
    frames: [
        {frames_text},
    ],
)
"""
    write(path, text)
    return path


def hash_reports(result):
    reports = []
    for line in result.stdout.splitlines():
        if line.startswith("runtime hash "):
            reports.append(json.loads(line[len("runtime hash "):]))
    return reports


def hash_lines(result):
    return [line for line in result.stdout.splitlines() if line.startswith("runtime hash ")]


def ensure_binaries(args):
    launcher = args.launcher.resolve()
    runtime = args.runtime.resolve()
    physics = args.physics.resolve()
    physics_cpp = args.physics_cpp.resolve()
    engine = args.engine.resolve()
    need_launcher = not launcher.is_file() or not physics_cpp.is_file()
    if need_launcher:
        run(sys.executable, ROOT / "tools" / "launcher" / "build.py")
    if not runtime.is_file() or not physics.is_file():
        run("cargo", "build", "-p", "runtime", "-p", "physics", "-p", "asset")
    if not engine.is_file():
        # Keep this separate: selecting the engine package with the cdylib crates unifies the
        # tracy feature into runtime.dll, whose profiler worker thread then blocks DLL unload.
        run("cargo", "build", "-p", "engine")
    for path in (launcher, runtime, physics, physics_cpp, engine):
        if not path.is_file():
            raise SystemExit(f"replay: missing required binary {path}")
    return {
        "launcher": launcher,
        "runtime": runtime,
        "physics": physics,
        "physics_cpp": physics_cpp,
        "engine": engine,
    }


def install_modules(out: Path, binaries):
    out.mkdir(parents=True, exist_ok=True)
    shutil.copy2(binaries["runtime"], out / ("runtime" + MODULE))
    shutil.copy2(binaries["physics"], out / ("physics" + MODULE))
    shutil.copy2(binaries["physics_cpp"], out / ("physics_cpp" + MODULE))


def run_launcher(launcher: Path, manifest: Path, args_text: str, modules, timeout=60):
    lines = ["launcher 1"]
    for name in modules:
        lines.append(f"module {name} {name}{MODULE}")
    lines.append("require session launcher.entry 1 runtime")
    lines.append("require scene anchor.scene 1 runtime")
    if "physics" in modules:
        lines.append("require physics anchor.physics 1 physics")
    if "physics_cpp" in modules:
        lines.append("require physics anchor.physics 1 physics_cpp")
    lines.append("entry session")
    lines.append("platform headless")
    lines.append(f"args {args_text}")
    write(manifest, "\n".join(lines) + "\n")
    return subprocess.run(
        [str(launcher), str(manifest)],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def check_success(name: str, result):
    details = f"{name}: exit {result.returncode}\n{result.stdout}{result.stderr}"
    assert result.returncode == 0, details
    assert "allocation balance" not in result.stderr, details
    assert "runtime: " not in result.stderr, details
    return details


def write_host_project(root: Path):
    write(
        root / "project.ron",
        """(version: 1, name: "replay-host", start_scene: "scenes/main.ron",
            scripts: "scripts", assets: "assets",
            rust: (package: "replay-host", bin: "replay-host"),
            game: Some((scripts_enabled: true, max_step_ms: 8.0, memory_limit_mb: 64, seed: 7)),
            editor: "editor.ron", engine: "engine.ron")
""",
    )
    write(
        root / "scenes/main.ron",
        """(
    guid: "00000000-0000-4000-8000-0000000007b1",
    nodes: [
        (id: 0, name: Some("Ground"),
         transform: (translation: (0.0, -0.5, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (20.0, 1.0, 20.0)),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: world)),
         rigid_body: Some((motion: static))),
        (id: 1, name: Some("Prop"),
         transform: (translation: (0.0, 4.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: prop)),
         rigid_body: Some((motion: dynamic))),
        (id: 2, name: Some("Hero"),
         transform: (translation: (3.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         character: Some((height: 1.8, radius: 0.3))),
        (id: 3, name: Some("Mover"),
         transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         script: Some((module: "mover.luau"))),
    ],
)
""",
    )
    write(
        root / "scripts/game.luau",
        "local Game = {}\nfunction Game.update(world, dt) end\nreturn Game\n",
    )
    write(
        root / "scripts/mover.luau",
        """local Mover = {}
function Mover.start(world, self, me)
    self.frames = 0
    self.position = vector.create(0, 2, 0)
end
function Mover.update(world, self, dt, me)
    self.frames = self.frames + 1
    self.position = vector.create(self.frames * 0.25, 2.0, 0.0)
    me:set_position(self.position)
    local prop = world:find("Prop")
    if prop and self.frames == 2 then
        prop:apply_impulse(vector.create(1.5, 0.0, -0.5))
    end
end
return Mover
""",
    )


def write_physics_project(root: Path):
    write(
        root / "project.ron",
        """(version: 1, name: "replay-physics", start_scene: "scenes/main.ron",
            scripts: "scripts", assets: "assets",
            rust: (package: "replay-physics", bin: "replay-physics"),
            game: Some((scripts_enabled: false, max_step_ms: 8.0, memory_limit_mb: 64, seed: 1)),
            editor: "editor.ron", engine: "engine.ron")
""",
    )
    write(
        root / "scenes/main.ron",
        """(
    guid: "00000000-0000-4000-8000-0000000007b2",
    nodes: [
        (id: 0, name: Some("Ground"),
         transform: (translation: (0.0, -0.5, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (20.0, 1.0, 20.0)),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: world)),
         rigid_body: Some((motion: static))),
        (id: 1, name: Some("Prop"),
         transform: (translation: (0.0, 6.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: prop)),
         rigid_body: Some((motion: dynamic, restitution: 0.2))),
        (id: 2, name: Some("Sphere"),
         transform: (translation: (1.5, 5.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         collider: Some((shape: sphere(radius: 0.4), layer: prop)),
         rigid_body: Some((motion: dynamic, restitution: 0.3))),
    ],
)
""",
    )


def write_provider_project(root: Path):
    write(
        root / "project.ron",
        """(version: 1, name: "replay-provider", start_scene: "scenes/main.ron",
            scripts: "scripts", assets: "assets",
            rust: (package: "replay-provider", bin: "replay-provider"),
            game: Some((scripts_enabled: true, max_step_ms: 8.0, memory_limit_mb: 64, seed: 3)),
            editor: "editor.ron", engine: "engine.ron")
""",
    )
    write(
        root / "scenes/main.ron",
        """(
    guid: "00000000-0000-4000-8000-0000000007b3",
    nodes: [
        (id: 0, name: Some("Ground"),
         transform: (translation: (0.0, -0.5, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (20.0, 1.0, 20.0)),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: world)),
         rigid_body: Some((motion: static))),
        (id: 1, name: Some("Prop"),
         transform: (translation: (0.0, 5.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: prop)),
         rigid_body: Some((motion: dynamic, restitution: 0.2))),
        (id: 2, name: Some("Ball"),
         transform: (translation: (1.0, 5.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         collider: Some((shape: sphere(radius: 0.4), layer: prop)),
         rigid_body: Some((motion: dynamic, restitution: 0.3))),
        (id: 3, name: Some("Hero"),
         transform: (translation: (-2.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         character: Some((height: 1.8, radius: 0.3))),
        (id: 4, name: Some("Tester"),
         transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         script: Some((module: "tester.luau"))),
    ],
)
""",
    )
    write(
        root / "scripts/game.luau",
        "local Game = {}\nfunction Game.update(world, dt) end\nreturn Game\n",
    )
    write(
        root / "scripts/tester.luau",
        """local Tester = {}
function Tester.start(world, self, me)
    self.frame = 0
    self.direction = 0.0
end
function Tester.update(world, self, dt, me)
    self.frame = self.frame + 1
    self.direction = math.sin(self.frame * 0.25)
    local prop = world:find("Prop")
    if prop and self.frame == 2 then
        prop:apply_impulse(vector.create(1.25, 0.0, -0.75))
    end
    local ball = world:find("Ball")
    if ball and self.frame == 4 then
        ball:set_linear_velocity(vector.create(-1.0, 0.5, 0.25))
    end
end
return Tester
""",
    )


def suite_host(out: Path, binaries, launcher_modules: Path):
    project = out / "projects" / "host"
    write_host_project(project)
    project_file = project / "project.ron"
    replay_dir = out / "replays"
    frames = []
    dt_cycle = [8_000_000, 16_000_000, 25_000_000, 0, 31_000_000, 7_000_000]
    for index in range(24):
        events = []
        if index == 1:
            events.append((1, 0, ord("W"), 1, 0))
        if index == 4:
            events.append((2, 0, ord("W"), 0, 0))
        if index == 6:
            events.append((3, 0, 0, 8, -4))
            events.append((6, 0, 0, 120, 0))
        if index == 9:
            events.append((4, 0, 0, 1, 0))
        if index == 10:
            events.append((5, 0, 0, 0, 0))
        focus = False if index == 12 else (True if index == 0 or index == 13 else None)
        frames.append(frame_ron(dt_cycle[index % len(dt_cycle)], events, focus))
    replay = write_replay(
        replay_dir / "host.ron",
        project_file,
        seed=7,
        mode="host",
        frames=frames,
        stop_frames=len(frames),
    )

    old_host = subprocess.run(
        [str(binaries["engine"]), "--replay", str(replay)],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=60,
    )
    old_details = check_success("old host replay", old_host)
    launcher_result = run_launcher(
        binaries["launcher"],
        launcher_modules / "host.manifest",
        f'--game --replay "{replay}"',
        ["runtime"],
    )
    launcher_details = check_success("launcher host replay", launcher_result)
    old_lines = hash_lines(old_host)
    launcher_lines = hash_lines(launcher_result)
    assert old_lines, old_details
    assert launcher_lines, launcher_details
    assert old_lines == launcher_lines, (
        "old host and launcher frame traces differ:\n"
        f"old:\n{old_host.stdout}\nlauncher:\n{launcher_result.stdout}"
    )
    reports = hash_reports(old_host)
    ticks = [report for report in reports if report["kind"] == "TickStateHash"]
    frame_reports = [report for report in reports if report["kind"] == "FrameStateHash"]
    assert len(frame_reports) == len(frames), f"expected {len(frames)} frame reports, got {len(frame_reports)}"
    assert ticks and all(report["format_version"] == 1 for report in reports)
    assert frame_reports[-1]["frame"] == len(frames)
    print(f"replay host: old host and launcher matched ({len(frame_reports)} frames, {len(ticks)} ticks)", flush=True)


def suite_tick(out: Path, binaries, launcher_modules: Path):
    project = out / "projects" / "tick"
    write_physics_project(project)
    project_file = project / "project.ron"
    replay_dir = out / "replays"

    def run_tick(name, frames, stop_ticks):
        replay = write_replay(
            replay_dir / f"{name}.ron",
            project_file,
            seed=1,
            mode="fixed_tick",
            frames=frames,
            stop_ticks=stop_ticks,
        )
        result = run_launcher(
            binaries["launcher"],
            launcher_modules / f"{name}.manifest",
            f'--game --replay "{replay}"',
            ["runtime"],
        )
        details = check_success(f"fixed-tick replay {name}", result)
        reports = hash_reports(result)
        ticks = [report for report in reports if report["kind"] == "TickStateHash"]
        assert len(ticks) == stop_ticks, f"{name}: expected {stop_ticks} tick reports, got {len(ticks)}"
        for report in reports:
            assert report["incomplete_reasons"] == [], f"{name}: {report}"
        return [(report["tick"], report["value"]) for report in ticks]

    one_frame_four = [frame_ron(4 * TICK_NS)]
    four_frames = [frame_ron(TICK_NS) for _ in range(4)]
    batched = run_tick("batched-4", one_frame_four, 4)
    stepped = run_tick("stepped-4", four_frames, 4)
    assert batched == stepped, f"tick sequence depends on frame batching:\n{batched}\n{stepped}"
    assert [tick for tick, _ in batched] == [1, 2, 3, 4]

    one_frame_two = run_tick("batched-2", one_frame_four, 2)
    two_frames = run_tick("stepped-2", four_frames[:2], 2)
    assert one_frame_two == two_frames, f"exact-tick stop differs:\n{one_frame_two}\n{two_frames}"
    assert one_frame_two == batched[:2]
    print("replay tick: fixed-tick hashes match across frame batching and exact tick stop", flush=True)


def suite_provider(out: Path, binaries, launcher_modules: Path):
    project = out / "projects" / "provider"
    write_provider_project(project)
    project_file = project / "project.ron"
    replay_dir = out / "replays"
    frames = []
    dt_cycle = [12_000_000, 18_000_000, 9_000_000, 21_000_000]
    for index in range(18):
        events = []
        if index == 2:
            events.append((1, 0, ord("D"), 1, 0))
        if index == 5:
            events.append((2, 0, ord("D"), 0, 0))
        if index == 8:
            events.append((3, 0, 0, 3, -2))
        frames.append(frame_ron(dt_cycle[index % len(dt_cycle)], events, True if index == 0 else None))
    replay = write_replay(
        replay_dir / "provider.ron",
        project_file,
        seed=3,
        mode="provider",
        frames=frames,
        stop_frames=len(frames),
    )

    providers = [
        ("rust-adapter", ["runtime"], "--game --replay"),
        ("rust-plugin", ["runtime", "physics"], "--game --replay"),
        ("cpp-plugin", ["runtime", "physics_cpp"], "--game --replay"),
    ]
    summaries = {}
    for name, modules, prefix in providers:
        outputs = []
        for repeat in range(2):
            manifest = launcher_modules / f"provider-{name}-{repeat}.manifest"
            result = run_launcher(
                binaries["launcher"],
                manifest,
                f'{prefix} "{replay}"',
                modules,
            )
            details = check_success(f"provider repeatability {name} #{repeat}", result)
            lines = hash_lines(result)
            assert lines, details
            reports = hash_reports(result)
            assert any(report["kind"] == "TickStateHash" for report in reports)
            assert any(report["kind"] == "FrameStateHash" for report in reports)
            for report in reports:
                assert report["incomplete_reasons"] == [], f"{name}: {report}"
            outputs.append(lines)
        assert outputs[0] == outputs[1], f"{name} is not repeatable"
        summaries[name] = (len(outputs[0]), len(hash_reports_single(outputs[0])))
    print(
        "replay provider: repeatability passed for "
        + ", ".join(f"{name} ({count} reports)" for name, (_, count) in summaries.items()),
        flush=True,
    )


def hash_reports_single(lines):
    return [json.loads(line[len("runtime hash "):]) for line in lines]


def main():
    parser = argparse.ArgumentParser(description="Run replay, fixed-tick and provider diagnostics suites")
    parser.add_argument("--suite", default="host,tick,provider",
                        help="comma-separated subset of: host,tick,provider")
    parser.add_argument("--launcher", type=Path,
                        default=ROOT / "target" / "launcher" / "dynamic" / ("launcher" + EXE))
    parser.add_argument("--runtime", type=Path, default=ROOT / "target" / "debug" / ("runtime" + MODULE))
    parser.add_argument("--physics", type=Path, default=ROOT / "target" / "debug" / ("physics" + MODULE))
    parser.add_argument("--physics-cpp", type=Path,
                        default=ROOT / "target" / "launcher" / "dynamic" / ("physics_cpp" + MODULE))
    parser.add_argument("--engine", type=Path, default=ROOT / "target" / "debug" / ("engine" + EXE))
    parser.add_argument("--out", type=Path, default=ROOT / "target" / "launcher" / "replay")
    args = parser.parse_args()
    suites = [name.strip() for name in args.suite.split(",") if name.strip()]
    invalid = [name for name in suites if name not in ("host", "tick", "provider")]
    if invalid:
        parser.error(f"unknown suite(s): {', '.join(invalid)}")
    binaries = ensure_binaries(args)
    out = args.out.resolve()
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    launcher_modules = out / "modules"
    install_modules(launcher_modules, binaries)
    if "host" in suites:
        suite_host(out, binaries, launcher_modules)
    if "tick" in suites:
        suite_tick(out, binaries, launcher_modules)
    if "provider" in suites:
        suite_provider(out, binaries, launcher_modules)
    print("replay: all requested suites passed", flush=True)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        if error.stderr:
            print(error.stderr, file=sys.stderr)
        raise SystemExit(error.returncode)
