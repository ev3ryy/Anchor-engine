import argparse
from pathlib import Path
import shutil
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[2]
WINDOWS = sys.platform == "win32"
MODULE = ".dll" if WINDOWS else ".so"
EXE = ".exe" if WINDOWS else ""


def run(*args, **kwargs):
    return subprocess.run(args, cwd=ROOT, check=True, **kwargs)


def main():
    parser = argparse.ArgumentParser(description="Run a project.ron through the C11 launcher and runtime plugin")
    parser.add_argument("--launcher", type=Path, default=ROOT / "target" / "launcher" / "dynamic" / ("launcher" + EXE))
    parser.add_argument("--runtime", type=Path, default=ROOT / "target" / "debug" / ("runtime" + MODULE))
    parser.add_argument("--physics", type=Path, default=ROOT / "target" / "debug" / ("physics" + MODULE))
    parser.add_argument("--asset", type=Path, default=ROOT / "target" / "debug" / ("asset" + MODULE))
    parser.add_argument("--out", type=Path, default=ROOT / "target" / "launcher" / "headless")
    parser.add_argument("--release", action="store_true", help="run a static release launcher")
    parser.add_argument("--physics-module", default=None)
    args = parser.parse_args()
    physics_module = args.physics_module or ("physics_cpp" if args.release else "physics")

    launcher = args.launcher.resolve()
    runtime_dll = args.runtime.resolve()
    physics_dll = args.physics.resolve()
    asset_dll = args.asset.resolve()
    if not args.release:
        if not launcher.is_file():
            run(sys.executable, ROOT / "tools" / "launcher" / "build.py")
        if not runtime_dll.is_file() or not physics_dll.is_file() or not asset_dll.is_file():
            run("cargo", "build", "-p", "runtime", "--features", "empty-plugin")
            run("cargo", "build", "-p", "physics", "-p", "asset")

    out = args.out.resolve()
    if out.exists():
        shutil.rmtree(out)
    (out / "scenes" / "materials").mkdir(parents=True)
    (out / "scripts").mkdir()
    if not args.release:
        shutil.copy2(runtime_dll, out / ("runtime" + MODULE))
        shutil.copy2(physics_dll, out / ("physics" + MODULE))
        shutil.copy2(asset_dll, out / ("asset" + MODULE))
    (out / "scenes" / "materials" / "white.mat.ron").write_text(
        """(guid: "99999999-9999-4999-8999-999999999999", color: (1.0, 1.0, 1.0, 1.0))""",
        encoding="utf-8",
    )
    (out / "project.ron").write_text(
        """(version: 1, name: "headless-smoke", start_scene: "scenes/main.ron",
            scripts: "scripts", assets: "assets",
            rust: (package: "", bin: ""),
            game: Some((scripts_enabled: true, max_step_ms: 8.0, memory_limit_mb: 64, seed: 1)),
            editor: "editor.ron", engine: "engine.ron")
""",
        encoding="utf-8",
    )
    (out / "scenes" / "main.ron").write_text(
        """(
    guid: "00000000-0000-4000-8000-000000000777",
    materials: {
        "99999999-9999-4999-8999-999999999999": "materials/white.mat.ron",
    },
    nodes: [
        (id: 0, name: Some("Ground"),
         transform: (translation: (0.0, -0.5, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (10.0, 1.0, 10.0)),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: world)),
         rigid_body: Some((motion: static))),
        (id: 1, name: Some("Prop"),
         transform: (translation: (0.0, 4.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: prop)),
         rigid_body: Some((motion: dynamic))),
        (id: 2, name: Some("Mover"),
         transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         script: Some((module: "mover.luau"))),
        (id: 3, name: Some("Hero"),
         transform: (translation: (3.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         character: Some((height: 1.8, radius: 0.3))),
    ],
)
""",
        encoding="utf-8",
    )
    (out / "scripts" / "game.luau").write_text(
        "local Game = {}\nfunction Game.update(world, dt) end\nreturn Game\n",
        encoding="utf-8",
    )
    (out / "scripts" / "mover.luau").write_text(
        "local Mover = {}\nfunction Mover.start(world, self, me) self.ran = true end\n"
        "function Mover.update(world, self, dt, me)\n"
        "  local prop = world:find('Prop')\n"
        "  if prop and not self.kicked then self.kicked = true; prop:apply_impulse(vector.create(1, 0, 0)) end\n"
        "  local hit = world:raycast(vector.create(5, 1, 0), vector.create(-1, 0, 0), 5, 'character')\n"
        "  if hit then self.hit = hit.distance end\n"
        "  me:set_position(vector.create(0, 2, 0))\n"
        "end\n"
        "return Mover\n",
        encoding="utf-8",
    )
    project = out / "project.ron"
    manifest = out / "runtime.manifest"
    manifest.write_text(
        f"""launcher 1
module runtime runtime{MODULE}
module {physics_module} {physics_module}{MODULE}
require session launcher.entry 1 runtime
require scene anchor.scene 1 runtime
require physics anchor.physics 1 {physics_module}
entry session
platform headless
args --game --project "{project}" --frames 12
""",
        encoding="utf-8",
    )
    result = subprocess.run(
        [str(launcher), str(manifest)],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=30,
    )
    details = f"headless: exit {result.returncode}\n{result.stdout}{result.stderr}"
    assert result.returncode == 0, details
    assert "allocation balance" not in result.stderr, details
    assert "runtime:" not in result.stderr, details

    def run_manifest(text):
        manifest.write_text(text, encoding="utf-8")
        return subprocess.run(
            [str(launcher), str(manifest)],
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=30,
        )

    rust_replay = run_manifest(
        f"""launcher 1
module runtime runtime{MODULE}
module {physics_module} {physics_module}{MODULE}
require session launcher.entry 1 runtime
require scene anchor.scene 1 runtime
require physics anchor.physics 1 {physics_module}
entry session
platform headless
args --game --project "{project}" --ticks 30 --deterministic --state-hash
"""
    )
    rust_details = f"headless rust replay: exit {rust_replay.returncode}\n{rust_replay.stdout}{rust_replay.stderr}"
    assert rust_replay.returncode == 0, rust_details
    assert "allocation balance" not in rust_replay.stderr, rust_details
    assert "runtime:" not in rust_replay.stderr, rust_details

    dll_replay = run_manifest(
        f"""launcher 1
module runtime runtime{MODULE}
module {physics_module} {physics_module}{MODULE}
module asset asset{MODULE}
require session launcher.entry 1 runtime
require scene anchor.scene 1 runtime
require physics anchor.physics 1 {physics_module}
require asset anchor.asset 1 asset
entry session
platform headless
background 1
args --game --project "{project}" --ticks 30 --deterministic --state-hash
"""
    )
    dll_details = f"headless physics DLL replay: exit {dll_replay.returncode}\n{dll_replay.stdout}{dll_replay.stderr}"
    assert dll_replay.returncode == 0, dll_details
    assert "allocation balance" not in dll_replay.stderr, dll_details
    assert "runtime:" not in dll_replay.stderr, dll_details
    # Smoke regression fixture only; replay.py checks hash coverage, framing and repeatability.
    assert "runtime hash " in rust_replay.stdout, rust_details
    assert rust_replay.stdout == dll_replay.stdout, (
        f"Rust adapter and physics DLL replays differ:\n{rust_replay.stdout}\n{dll_replay.stdout}"
    )

    asset_replay = run_manifest(
        f"""launcher 1
module runtime runtime{MODULE}
module {physics_module} {physics_module}{MODULE}
module asset asset{MODULE}
require session launcher.entry 1 runtime
require scene anchor.scene 1 runtime
require physics anchor.physics 1 {physics_module}
require asset anchor.asset 1 asset
entry session
platform headless
background 1
args --game --project "{project}" --ticks 30 --deterministic --state-hash --asset-report
"""
    )
    asset_details = (
        f"headless asset replay: exit {asset_replay.returncode}\n"
        f"{asset_replay.stdout}{asset_replay.stderr}"
    )
    assert asset_replay.returncode == 0, asset_details
    assert "allocation balance" not in asset_replay.stderr, asset_details
    assert "runtime: " not in asset_replay.stderr, asset_details
    assert "runtime assets: 1 loaded, 0 failed" in asset_replay.stdout, asset_details
    state_line = next(
        line for line in dll_replay.stdout.splitlines() if line.startswith("runtime hash ")
    )
    assert state_line in asset_replay.stdout.splitlines(), (
        f"asset replay changed the simulation state:\n{asset_replay.stdout}\n{dll_replay.stdout}"
    )

    manifest.write_text(
        f"""launcher 1
module runtime runtime{MODULE}
module {physics_module} {physics_module}{MODULE}
require session launcher.entry 1 runtime
require physics anchor.physics 1 {physics_module}
entry session
platform headless
args --game --project "{project}" --ticks 2
""",
        encoding="utf-8",
    )
    result = subprocess.run(
        [str(launcher), str(manifest)],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=30,
    )
    details = f"headless ticks: exit {result.returncode}\n{result.stdout}{result.stderr}"
    assert result.returncode == 0, details
    assert "allocation balance" not in result.stderr, details

    manifest.write_text(
        f"""launcher 1
module runtime runtime{MODULE}
module {physics_module} {physics_module}{MODULE}
require session launcher.entry 1 runtime
require physics anchor.physics 1 {physics_module}
entry session
platform headless
args --game
""",
        encoding="utf-8",
    )
    result = subprocess.run(
        [str(launcher), str(manifest)],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=30,
    )
    details = f"headless invalid args: exit {result.returncode}\n{result.stdout}{result.stderr}"
    assert result.returncode == 1, details
    assert "a project path is required" in result.stderr, details
    assert "entry start failed" in result.stderr, details

    manifest.write_text(
        f"""launcher 1
module runtime runtime{MODULE}
require session launcher.entry 1 runtime
require scene anchor.scene 1 runtime
entry session
platform headless
args --game --project "{project}"
""",
        encoding="utf-8",
    )
    result = subprocess.run(
        [str(launcher), str(manifest)],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=30,
    )
    details = f"headless missing physics: exit {result.returncode}\n{result.stdout}{result.stderr}"
    assert result.returncode == 1, details
    assert "physics role is required" in result.stderr, details
    assert "entry start failed" in result.stderr, details
    print("headless: runtime plugin acceptance tests passed", flush=True)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        if error.stderr:
            print(error.stderr, file=sys.stderr)
        raise SystemExit(error.returncode)
