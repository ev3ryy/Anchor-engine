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
    parser = argparse.ArgumentParser(description="Run editor acceptance scenarios through the C11 launcher")
    parser.add_argument("--launcher", type=Path, default=ROOT / "target" / "launcher" / "dynamic" / ("launcher" + EXE))
    parser.add_argument("--out", type=Path, default=ROOT / "target" / "launcher" / "editor")
    parser.add_argument("--release", action="store_true", help="run a static release launcher")
    args = parser.parse_args()

    launcher = args.launcher.resolve()
    modules = {
        "runtime": ROOT / "target" / "debug" / ("runtime" + MODULE),
        "physics_cpp": ROOT / "target" / "launcher" / "dynamic" / ("physics_cpp" + MODULE),
        "asset": ROOT / "target" / "debug" / ("asset" + MODULE),
        "render": ROOT / "target" / "debug" / ("render" + MODULE),
        "editor": ROOT / "target" / "debug" / ("editor" + MODULE),
        "winit": ROOT / "target" / "debug" / ("window" + MODULE),
    }
    if not args.release:
        if not launcher.is_file() or not modules["physics_cpp"].is_file():
            run(sys.executable, ROOT / "tools" / "launcher" / "build.py")
        if not all(path.is_file() for path in modules.values()):
            run("cargo", "build", "-p", "runtime", "--features", "empty-plugin")
            run("cargo", "build", "-p", "physics", "-p", "asset",
                "-p", "render", "-p", "editor", "-p", "window")

    out = args.out.resolve()
    if out.exists():
        shutil.rmtree(out)
    (out / "scenes" / "materials").mkdir(parents=True)
    (out / "scripts").mkdir()
    (out / "assets").mkdir()
    if not args.release:
        for name, path in modules.items():
            target_name = "window" if name == "winit" else name
            shutil.copy2(path, out / (target_name + MODULE))
        # The cargo cdylib is `window`; its descriptor is named `winit`.
        shutil.copy2(modules["winit"], out / ("winit" + MODULE))

    write(
        out / "scenes" / "materials" / "white.mat.ron",
        """(guid: "99999999-9999-4999-8999-999999999999", color: (1.0, 1.0, 1.0, 1.0))""",
    )
    write(
        out / "project.ron",
        """(version: 1, name: "editor-smoke", start_scene: "scenes/main.ron",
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
    project = out / "project.ron"
    manifest = out / "editor.manifest"

    def run_manifest(platform: str, frames: int, extra: str = ""):
        windowed = platform == "window"
        profile = PROFILES["editor"]
        writable_modules = [module.name for module in profile.modules if module.name != "winit"]
        write(
            manifest,
            manifest_text(
                profile,
                f'--editor --project "{project}" --frames {frames} --deterministic '
                f'--state-hash --render-report {extra}',
                MODULE,
                module_names=None if windowed else writable_modules,
                role_names=None if windowed else ["session", "scene", "physics", "asset", "render", "editor"],
                platform="window" if windowed else "headless",
            ),
        )
        result = subprocess.run(
            [str(launcher), str(manifest)],
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=60,
        )
        details = f"editor {platform}: exit {result.returncode}\n{result.stdout}{result.stderr}"
        assert result.returncode == 0, details
        assert "allocation balance" not in result.stderr, details
        assert "runtime: " not in result.stderr, details
        return result

    headless = run_manifest("headless", 3)
    assert "runtime hash " in headless.stdout, headless.stdout
    assert "runtime render: frames 0" not in headless.stdout

    windowed = run_manifest("window", 4)
    assert "runtime render: frames 4" in windowed.stdout, windowed.stdout
    assert "runtime hash " in windowed.stdout, windowed.stdout
    # The editor persists settings on close.
    assert (out / "editor.ron").is_file(), "editor.ron was not saved"
    assert (out / "engine.ron").is_file(), "engine.ron was not saved"
    print("editor: acceptance tests passed", flush=True)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        if error.stderr:
            print(error.stderr, file=sys.stderr)
        raise SystemExit(error.returncode)
