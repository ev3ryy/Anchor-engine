import argparse
from pathlib import Path
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from graph import PROFILES, manifest_text


ROOT = Path(__file__).resolve().parents[2]
WINDOWS = sys.platform == "win32"
MODULE = ".dll" if WINDOWS else ".so"
EXE = ".exe" if WINDOWS else ""


def run(*args, **kwargs):
    return subprocess.run(args, cwd=ROOT, check=True, **kwargs)


def write(path: Path, text: str):
    path.write_text(text, encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description="Run the windowed game client through the C11 launcher")
    parser.add_argument("--launcher", type=Path, default=ROOT / "target" / "launcher" / "dynamic" / ("launcher" + EXE))
    parser.add_argument("--runtime", type=Path, default=ROOT / "target" / "debug" / ("runtime" + MODULE))
    parser.add_argument("--physics-cpp", type=Path, default=ROOT / "target" / "launcher" / "dynamic" / ("physics_cpp" + MODULE))
    parser.add_argument("--asset", type=Path, default=ROOT / "target" / "debug" / ("asset" + MODULE))
    parser.add_argument("--render", type=Path, default=ROOT / "target" / "debug" / ("render" + MODULE))
    parser.add_argument(
        "--window",
        type=Path,
        default=ROOT / "target" / "launcher" / "dynamic" / ("window" + MODULE),
    )
    parser.add_argument("--out", type=Path, default=ROOT / "target" / "launcher" / "game")
    parser.add_argument("--release", action="store_true", help="run a static release launcher")
    args = parser.parse_args()

    launcher = args.launcher.resolve()
    modules = {
        "runtime": args.runtime.resolve(),
        "physics_cpp": args.physics_cpp.resolve(),
        "asset": args.asset.resolve(),
        "render": args.render.resolve(),
        "window": args.window.resolve(),
    }
    if not args.release:
        if not launcher.is_file() or not modules["window"].is_file() or not modules["physics_cpp"].is_file():
            run(sys.executable, ROOT / "tools" / "launcher" / "build.py")
        if not all(path.is_file() for path in modules.values()):
            run("cargo", "build", "-p", "runtime", "--features", "empty-plugin")
            run("cargo", "build", "-p", "physics", "-p", "asset", "-p", "render")

    out = args.out.resolve()
    if out.exists():
        shutil.rmtree(out)
    (out / "scenes" / "materials").mkdir(parents=True)
    (out / "scripts").mkdir()
    if not args.release:
        for name, path in modules.items():
            shutil.copy2(path, out / (name + MODULE))

    write(
        out / "scenes" / "materials" / "white.mat.ron",
        """(guid: "99999999-9999-4999-8999-999999999999", color: (1.0, 1.0, 1.0, 1.0))""",
    )
    write(
        out / "project.ron",
        """(version: 1, name: "game-smoke", start_scene: "scenes/main.ron",
            scripts: "scripts", assets: "assets",
            rust: (package: "", bin: ""),
            game: Some((scripts_enabled: true, max_step_ms: 8.0, memory_limit_mb: 64, seed: 1)),
            editor: "editor.ron", engine: "engine.ron")
""",
    )
    write(
        out / "scenes" / "main.ron",
        """(
    guid: "00000000-0000-4000-8000-000000000778",
    materials: {
        "99999999-9999-4999-8999-999999999999": "materials/white.mat.ron",
    },
    nodes: [
        (id: 0, name: Some("Ground"),
         transform: (translation: (0.0, -0.5, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (10.0, 1.0, 10.0)),
         mesh: Some((primitive: cube, material: "99999999-9999-4999-8999-999999999999")),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: world)),
         rigid_body: Some((motion: static))),
        (id: 1, name: Some("Prop"),
         transform: (translation: (0.0, 4.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         mesh: Some((primitive: cube, material: "99999999-9999-4999-8999-999999999999")),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: prop)),
         rigid_body: Some((motion: dynamic))),
        (id: 2, name: Some("Camera"),
         transform: (translation: (0.0, 3.0, 7.0), rotation: (-0.17068714, 0.0, 0.0, 0.98532528), scale: (1.0, 1.0, 1.0)),
         camera: Some((fov_y: 1.0, near: 0.1, far: 100.0))),
        (id: 3, name: Some("Sun"),
         transform: (translation: (0.0, 0.0, 0.0), rotation: (-0.70710678, 0.0, 0.0, 0.70710678), scale: (1.0, 1.0, 1.0)),
         light: Some((color: (1.0, 0.96, 0.9), intensity: 3.0, kind: directional))),
        (id: 4, name: Some("Environment"),
         transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         environment: Some((sky: (0.06, 0.09, 0.15), ground: (0.03, 0.03, 0.035), ambient_intensity: 0.5))),
    ],
    game_camera: Some(2),
)
""",
    )
    write(
        out / "scripts" / "game.luau",
        "local Game = {}\nfunction Game.update(world, dt) end\nreturn Game\n",
    )
    write(
        out / "scripts" / "camera.luau",
        "local Camera = {}\nfunction Camera.start(world, self, me) self.t = 0 end\n"
        "function Camera.update(world, self, dt, me)\n"
        "  self.t = (self.t or 0) + dt\n"
        "  local lift = self.t % 1.0\n"
        "  me:set_position(vector.create(0, 3 + lift * 0.25, 7))\n"
        "end\nreturn Camera\n",
    )
    # Attach the camera script to the camera node by reusing the scene with a script component.
    scene = (out / "scenes" / "main.ron").read_text(encoding="utf-8")
    scene = scene.replace(
        'camera: Some((fov_y: 1.0, near: 0.1, far: 100.0))),',
        'camera: Some((fov_y: 1.0, near: 0.1, far: 100.0)),\n'
        '         script: Some((module: "camera.luau"))),',
    )
    write(out / "scenes" / "main.ron", scene)

    manifest = out / "game.manifest"
    project = out / "project.ron"

    def run_manifest(mode: str, frames: int = 12, extra: str = ""):
        write(
            manifest,
            manifest_text(
                PROFILES["game"],
                f'--game --project "{project}" --frames {frames} --deterministic '
                f'--frame-prep {mode} --render-report {extra}',
                MODULE,
            ),
        )
        result = subprocess.run(
            [str(launcher), str(manifest)],
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=60,
        )
        details = f"game {mode}: exit {result.returncode}\n{result.stdout}{result.stderr}"
        assert result.returncode == 0, details
        assert "allocation balance" not in result.stderr, details
        assert "runtime: " not in result.stderr, details
        assert f"runtime render: frames {frames}" in result.stdout, details
        assert "prep_jobs" in result.stdout, details
        return result

    serial = run_manifest("serial", extra="--asset-report --state-hash")
    jobs = run_manifest("jobs", extra="--asset-report --state-hash")
    assert "runtime assets: 1 loaded, 0 failed" in serial.stdout
    assert "runtime assets: 1 loaded, 0 failed" in jobs.stdout
    assert "prep_serial 12" in serial.stdout, serial.stdout
    assert "prep_jobs 12" in jobs.stdout, jobs.stdout
    serial_hash = next(line for line in serial.stdout.splitlines() if line.startswith("runtime hash "))
    jobs_hash = next(line for line in jobs.stdout.splitlines() if line.startswith("runtime hash "))
    assert serial_hash == jobs_hash, f"serial and jobs differed:\n{serial.stdout}\n{jobs.stdout}"
    serial_render = next(line for line in serial.stdout.splitlines() if line.startswith("runtime render:"))
    jobs_render = next(line for line in jobs.stdout.splitlines() if line.startswith("runtime render:"))
    # The prep counters differ by design; every scene/render count must match.
    serial_counts = serial_render.split("prep_jobs")[0]
    jobs_counts = jobs_render.split("prep_jobs")[0]
    assert serial_counts == jobs_counts, f"{serial_render}\n{jobs_render}"

    # A missing material must leave the renderer on its error material instead of failing the frame.
    missing_scene = scene.replace(
        "materials: {\n        \"99999999-9999-4999-8999-999999999999\": \"materials/white.mat.ron\",\n    },",
        "materials: {},",
    ).replace(
        "99999999-9999-4999-8999-999999999999",
        "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
    )
    write(out / "scenes" / "main.ron", missing_scene)
    missing = run_manifest("jobs", frames=3)
    assert "runtime render: frames 3" in missing.stdout, missing.stdout

    # Closing during loading: one frame exits through the normal stop path and drains asset jobs.
    write(out / "scenes" / "main.ron", scene)
    early = run_manifest("serial", frames=1)
    assert "runtime render: frames 1" in early.stdout, early.stdout
    print("game: windowed client acceptance tests passed", flush=True)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        if error.stderr:
            print(error.stderr, file=sys.stderr)
        raise SystemExit(error.returncode)
