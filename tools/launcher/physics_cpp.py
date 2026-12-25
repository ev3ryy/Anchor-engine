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


def write(path: Path, text: str):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


SCENE = """(
    guid: "00000000-0000-4000-8000-000000000901",
    nodes: [
        (id: 0, name: Some("Ground"),
         transform: (translation: (0.0, -0.5, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (20.0, 1.0, 20.0)),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: world)),
         rigid_body: Some((motion: static))),
        (id: 1, name: Some("Wall"),
         transform: (translation: (5.0, 1.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 2.0, 4.0)),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: prop)),
         rigid_body: Some((motion: static))),
        (id: 2, name: Some("Prop"),
         transform: (translation: (0.0, 4.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: prop)),
         rigid_body: Some((motion: dynamic))),
        (id: 3, name: Some("Sphere"),
         transform: (translation: (1.0, 5.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         collider: Some((shape: sphere(radius: 0.4), layer: prop)),
         rigid_body: Some((motion: dynamic, restitution: 0.3, gravity_factor: 0.8))),
        (id: 4, name: Some("Capsule"),
         transform: (translation: (-1.0, 6.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         collider: Some((shape: capsule(half_height: 0.5, radius: 0.25), layer: prop)),
         rigid_body: Some((motion: dynamic))),
        (id: 5, name: Some("Cylinder"),
         transform: (translation: (2.0, 6.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         collider: Some((shape: cylinder(half_height: 0.4, radius: 0.3), layer: prop)),
         rigid_body: Some((motion: dynamic, mass: Some(2.0)))),
        (id: 6, name: Some("Kinematic"),
         transform: (translation: (3.0, 0.5, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: prop)),
         rigid_body: Some((motion: kinematic))),
        (id: 7, name: Some("Sensor"),
         transform: (translation: (0.0, 2.0, 2.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (2.0, 2.0, 2.0)),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: prop, sensor: true)),
         rigid_body: Some((motion: static))),
        (id: 8, name: Some("Hero"),
         transform: (translation: (3.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         collider: Some((shape: capsule(half_height: 0.9, radius: 0.3), layer: character)),
         character: Some((height: 1.8, radius: 0.3))),
        (id: 9, name: Some("MarkerA"),
         transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0))),
        (id: 10, name: Some("MarkerB"),
         transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0))),
        (id: 11, name: Some("MarkerC"),
         transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0))),
        (id: 12, name: Some("MarkerD"),
         transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0))),
        (id: 13, name: Some("MarkerE"),
         transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0))),
        (id: 14, name: Some("Tester"),
         transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         script: Some((module: "tester.luau"))),
    ],
    game_camera: None,
)
"""

TUNING = """--!native
local Tester = {}

function Tester.start(world, self, me)
    self.frame = 0
    self.spawned = nil
end

function Tester.update(world, self, dt, me)
    self.frame += 1
    local prop = world:find("Prop")
    local sphere = world:find("Sphere")
    local capsule = world:find("Capsule")
    local cylinder = world:find("Cylinder")
    local kinematic = world:find("Kinematic")
    local hero = world:find("Hero")
    local marker_a = world:find("MarkerA")
    local marker_b = world:find("MarkerB")
    local marker_c = world:find("MarkerC")
    local marker_d = world:find("MarkerD")
    local marker_e = world:find("MarkerE")
    if not (prop and sphere and capsule and cylinder and kinematic and hero and
        marker_a and marker_b and marker_c and marker_d and marker_e) then
        return
    end
    if self.frame == 1 then
        prop:apply_impulse(vector.create(2.0, 3.0, -1.0))
        sphere:apply_impulse_at(vector.create(1.0, 5.0, 0.0), vector.create(0.5, 2.0, 0.25))
        cylinder:set_linear_velocity(vector.create(-1.0, 0.0, 1.0))
    end
    if self.frame == 5 then
        self.spawned = world:spawn({
            name = "Spawned",
            position = vector.create(-2.0, 3.0, 1.0),
            collider = { shape = "box", half_extent = vector.create(0.5, 0.5, 0.5), layer = "prop" },
            rigid_body = { motion = "dynamic" },
        })
    end
    if self.frame == 20 and self.spawned then
        if world:alive(self.spawned) then
            self.spawned:despawn()
        end
    end
    if self.frame == 31 then
        world:spawn({
            name = "Spawned2",
            position = vector.create(-3.0, 5.0, -1.0),
            collider = { shape = "sphere", radius = 0.35, layer = "prop" },
            rigid_body = { motion = "dynamic", restitution = 0.4 },
        })
    end
    kinematic:set_position(vector.create(3.0 + math.sin(self.frame * 0.1) * 0.5, 0.5, 0.0))
    local hit = world:raycast(vector.create(0.0, 3.0, 6.0), vector.create(0.0, 0.0, -1.0), 20.0, "prop")
    if hit then
        marker_a:set_position(hit.point)
    else
        marker_a:set_position(vector.create(-99.0, 0.0, 0.0))
    end
    local cast = world:shape_cast({ shape = "sphere", radius = 0.5 },
        vector.create(1.0, 8.0, 0.0), { 0.0, 0.0, 0.0, 1.0 },
        vector.create(0.0, -1.0, 0.0), 10.0, "prop")
    if cast then
        marker_b:set_position(cast.point)
    else
        marker_b:set_position(vector.create(-98.0, 0.0, 0.0))
    end
    local overlaps = world:overlaps_sphere(vector.create(0.0, 0.5, 0.0), 1.5, "prop")
    marker_c:set_position(vector.create(#overlaps, 0.0, 0.0))
    local velocity = world:linear_velocity(prop)
    if velocity then
        marker_d:set_position(vector.create(velocity.x, velocity.y, velocity.z))
    else
        marker_d:set_position(vector.create(-97.0, 0.0, 0.0))
    end
    local contacts = world:contacts()
    local sensors = 0
    for _, contact in contacts do
        if contact.sensor then sensors += 1 end
    end
    marker_e:set_position(vector.create(#contacts, sensors, world:time))
end

return Tester
"""


def main():
    parser = argparse.ArgumentParser(description="Verify C++/Jolt physics provider parity with Rust")
    parser.add_argument("--launcher", type=Path, default=ROOT / "target" / "launcher" / "dynamic" / ("launcher" + EXE))
    parser.add_argument("--runtime", type=Path, default=ROOT / "target" / "debug" / ("runtime" + MODULE))
    parser.add_argument("--physics", type=Path, default=ROOT / "target" / "debug" / ("physics" + MODULE))
    parser.add_argument("--physics-cpp", type=Path, default=ROOT / "target" / "launcher" / "dynamic" / ("physics_cpp" + MODULE))
    parser.add_argument("--out", type=Path, default=ROOT / "target" / "launcher" / "physics-cpp")
    args = parser.parse_args()

    launcher = args.launcher.resolve()
    runtime_dll = args.runtime.resolve()
    physics_dll = args.physics.resolve()
    cpp_dll = args.physics_cpp.resolve()
    if not launcher.is_file():
        run(sys.executable, ROOT / "tools" / "launcher" / "build.py")
    if not runtime_dll.is_file():
        run("cargo", "build", "-p", "runtime", "-p", "physics", "-p", "asset")
    if not cpp_dll.is_file():
        run(sys.executable, ROOT / "tools" / "launcher" / "build.py")

    out = args.out.resolve()
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    shutil.copy2(runtime_dll, out / ("runtime" + MODULE))
    shutil.copy2(physics_dll, out / ("physics" + MODULE))
    shutil.copy2(cpp_dll, out / ("physics_cpp" + MODULE))
    write(out / "project.ron", """(version: 1, name: "cpp-parity", start_scene: "scenes/main.ron",
    scripts: "scripts", assets: "assets",
    rust: (package: "cpp-parity", bin: "cpp-parity"),
    game: Some((scripts_enabled: true, max_step_ms: 8.0, memory_limit_mb: 64, seed: 1)),
    editor: "editor.ron", engine: "engine.ron")
""")
    write(out / "scenes" / "main.ron", SCENE)
    write(out / "scripts" / "game.luau", "local Game = {}\nfunction Game.update(world, dt) end\nreturn Game\n")
    write(out / "scripts" / "tester.luau", TUNING)
    project = out / "project.ron"
    manifest = out / "parity.manifest"

    def run_case(name: str, physics_module: str | None, provider: str | None):
        lines = ["launcher 1", f"module runtime runtime{MODULE}"]
        roles = [
            "require session launcher.entry 1 runtime",
            "require scene anchor.scene 1 runtime",
        ]
        if physics_module:
            lines.append(f"module {physics_module} {physics_module}{MODULE}")
            roles.append(f"require physics anchor.physics 1 {provider}")
        lines.append("entry session")
        lines.append("platform headless")
        lines.extend(roles)
        lines.append(
            f'args --game --project "{project}" --ticks 90 --deterministic --state-hash'
        )
        manifest.write_text("\n".join(lines) + "\n", encoding="utf-8")
        result = subprocess.run(
            [str(launcher), str(manifest)],
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=60,
        )
        details = f"{name}: exit {result.returncode}\n{result.stdout}{result.stderr}"
        assert result.returncode == 0, details
        assert "allocation balance" not in result.stderr, details
        assert "runtime:" not in result.stderr, details
        state = [line for line in result.stdout.splitlines() if line.startswith("runtime hash ")]
        assert state, details
        print(f"{name}: {state[0]}", flush=True)
        return state[0]

    adapter = run_case("rust-adapter", None, None)
    plugin = run_case("rust-plugin", "physics", "physics")
    cpp = run_case("cpp-plugin", "physics_cpp", "physics_cpp")
    # Smoke parity regression fixture; replay.py owns repeatability coverage.
    assert adapter == plugin == cpp, f"replay mismatch: {adapter} {plugin} {cpp}"
    print("physics_cpp: parity replay passed", flush=True)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        if error.stderr:
            print(error.stderr, file=sys.stderr)
        raise SystemExit(error.returncode)
