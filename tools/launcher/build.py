import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from graph import PROFILES, static_registry_source


ROOT = Path(__file__).resolve().parents[2]
LAUNCHER = ROOT / "launcher"
CORE_REVISION = "69120b2968757421d2fbdd0496befeac5d9aaa49"
WINDOWS = sys.platform == "win32"
EXE = ".exe" if WINDOWS else ""
MODULE = ".dll" if WINDOWS else ".so"
LIB_PREFIX = "" if WINDOWS else "lib"
LIB_SUFFIX = ".lib" if WINDOWS else ".a"
TARGET = "x86_64-pc-windows-msvc" if WINDOWS else "x86_64-unknown-linux-gnu"


def run(*args, **kwargs):
    return subprocess.run(args, cwd=ROOT, check=True, **kwargs)


def capture(*args, **kwargs):
    result = subprocess.run(args, cwd=ROOT, capture_output=True, text=True, **kwargs)
    if result.returncode != 0:
        if result.stdout:
            print(result.stdout, file=sys.stderr)
        if result.stderr:
            print(result.stderr, file=sys.stderr)
        raise subprocess.CalledProcessError(result.returncode, args)
    return result


def clang_tool(name):
    llvm_bin = os.environ.get("LLVM_BIN")
    candidates = []
    if llvm_bin:
        candidates.append(Path(llvm_bin) / (name + EXE))
    on_path = shutil.which(name)
    if on_path:
        candidates.append(Path(on_path))
    if WINDOWS:
        candidates.append(Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "LLVM" / "bin" / (name + EXE))
    for path in candidates:
        if path.is_file():
            return path
    raise SystemExit(f"launcher: cannot find {name}; set LLVM_BIN or PATH")


def archive_tool():
    for name in ("llvm-ar", "ar"):
        try:
            return clang_tool(name)
        except SystemExit:
            continue
    raise SystemExit("launcher: cannot find llvm-ar or ar")


def nm_tool():
    for name in ("llvm-nm", "nm"):
        try:
            return clang_tool(name)
        except SystemExit:
            continue
    return None


def check_panic_unwind():
    flags = os.environ.get("CARGO_ENCODED_RUSTFLAGS", "") + " " + os.environ.get("RUSTFLAGS", "")
    if "panic=abort" in flags:
        raise SystemExit("launcher: Rust plugins require panic=unwind for the C ABI panic barrier")
    for profile in ("dev", "release", "profiling"):
        key = f"CARGO_PROFILE_{profile.upper()}_PANIC"
        if os.environ.get(key, "").strip() == "abort":
            raise SystemExit(f"launcher: {key}=abort disables the Rust plugin panic barrier")
    try:
        import tomllib
    except ImportError:
        tomllib = None
    if tomllib is not None:
        manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        for name, profile in manifest.get("profile", {}).items():
            if isinstance(profile, dict) and profile.get("panic") == "abort":
                raise SystemExit(
                    f"launcher: profile.{name} sets panic=abort; Rust plugins require panic=unwind"
                )


def check_core(core):
    revision = run("git", "-C", core, "rev-parse", "HEAD", capture_output=True, text=True).stdout.strip()
    if revision != CORE_REVISION:
        raise SystemExit(f"launcher: {core} is at {revision}; expected {CORE_REVISION}")
    if run("git", "-C", core, "status", "--porcelain", "--untracked-files=no",
           capture_output=True, text=True).stdout:
        raise SystemExit(f"launcher: {core} has tracked changes; use a clean checkout of {CORE_REVISION}")


def common_flags(core, static):
    flags = ["--target=" + TARGET, "-march=x86-64-v2", "-O2" if static else "-g",
             "-Wall", "-Wextra", "-Werror", "-I", core, "-I", LAUNCHER / "include",
             "-I", LAUNCHER / "src"]
    if WINDOWS:
        flags += ["-fms-runtime-lib=dll", "-D_CRT_SECURE_NO_WARNINGS"]
    else:
        flags += ["-pthread"]
    if static:
        flags += ["-DHOST_PLUGINS_STATIC", "-DNDEBUG"]
    return flags


def base_link(static):
    if WINDOWS:
        return ["-fuse-ld=lld", "-Wl,/nodefaultlib:libcmt,/nodefaultlib:libcpmt,/defaultlib:msvcrt"]
    return ["-pthread", "-ldl"]


CFLAGS = ["-std=c11", "-Wpedantic", "-Wshadow", "-Wvla", "-Wstrict-prototypes", "-Wmissing-prototypes"]


def add_rust_native_libs(link, libraries):
    for library in libraries.splitlines()[0].split():
        link += ["-Xlinker", library] if WINDOWS else [library]
    for directory in cargo_link_search_dirs():
        if WINDOWS:
            link += ["-Wl,/LIBPATH:" + str(directory)]
        else:
            link += ["-L" + str(directory)]


def cargo_target_dir():
    configured = os.environ.get("CARGO_TARGET_DIR")
    if not configured:
        return ROOT / "target"
    path = Path(configured)
    return path if path.is_absolute() else (ROOT / path)


def oxijolt_prebuilt(profile="release"):
    build_root = cargo_target_dir() / profile / "build"
    if not build_root.is_dir():
        return None
    for crate_dir in sorted(build_root.iterdir()):
        if not crate_dir.is_dir() or not crate_dir.name.startswith("oxijolt-sys"):
            continue
        for hash_dir in sorted(crate_dir.iterdir()):
            prebuilt_root = hash_dir / "out" / "prebuilt"
            if not prebuilt_root.is_dir():
                continue
            for directory in sorted(prebuilt_root.iterdir()):
                if not directory.is_dir():
                    continue
                if not (directory / "include" / "joltc.h").is_file():
                    continue
                if (directory / "lib" / "joltc.lib").is_file() or (
                    directory / "lib" / "libjoltc.a"
                ).is_file():
                    return directory
    return None


def ensure_oxijolt_prebuilt(profile="debug"):
    prebuilt = oxijolt_prebuilt(profile)
    if prebuilt is None:
        command = ["cargo", "build", "-p", "physics", "--lib"]
        if profile == "release":
            command.append("--release")
        run(*command)
        prebuilt = oxijolt_prebuilt(profile)
    if prebuilt is None:
        raise SystemExit(f"launcher: cannot locate oxijolt-sys prebuilt libraries for {profile}")
    return prebuilt


def jolt_libraries(prebuilt):
    libraries = []
    if WINDOWS:
        libraries += [str(prebuilt / "lib" / "joltc.lib"), str(prebuilt / "lib" / "Jolt.lib")]
    else:
        libraries += [str(prebuilt / "lib" / "libjoltc.a"), str(prebuilt / "lib" / "libJolt.a")]
    return libraries


def cargo_link_search_dirs():
    root = cargo_target_dir() / "release" / "build"
    directories = []
    seen = set()
    if not root.is_dir():
        return directories
    for pattern in ("*/*/output", "*/*/run/stdout"):
        for path in root.glob(pattern):
            try:
                text = path.read_text(encoding="utf-8", errors="replace")
            except OSError:
                continue
            for line in text.splitlines():
                if not line.startswith("cargo:rustc-link-search="):
                    continue
                value = line.split("=", 1)[1]
                if "=" in value:
                    prefix, value = value.split("=", 1)
                    if prefix not in ("native", "framework", "all", "dependency"):
                        continue
                directory = Path(value.strip())
                key = str(directory).lower()
                if key not in seen and directory.is_dir():
                    seen.add(key)
                    directories.append(directory)
    return directories


def compile_core(core, out, static):
    clang = clang_tool("clang")
    flags = common_flags(core, static)
    objects = []
    for source in [core / "engine_unity.c", *sorted((LAUNCHER / "src").glob("*.c"))]:
        obj = out / (source.stem + ".o")
        run(clang, *flags, *CFLAGS, "-DPROF_ENABLED=1", "-c", source, "-o", obj)
        objects.append(obj)
    return flags, objects


def build_cpp_archive(out, flags, name, source, defines=(), include=()):
    compiler = clang_tool("clang++")
    obj = out / (name + ".o")
    run(compiler, *flags, "-std=c++20", *defines, *include, "-DPLUGIN_STATIC", "-c", source, "-o", obj)
    archive = out / (name + LIB_SUFFIX)
    if archive.exists():
        archive.unlink()
    run(archive_tool(), "rcs", archive, obj)
    return archive


def build_profile_static(core, out_root, profile_name):
    profile = PROFILES[profile_name]
    out = out_root / "release" / profile_name
    out.mkdir(parents=True, exist_ok=True)
    common = out_root / "release" / "common"
    common.mkdir(parents=True, exist_ok=True)

    # One aggregating Rust staticlib per profile, built with the MSVC /MD ABI that
    # matches the clang-compiled launcher. Cargo's default target is already
    # dynamic-CRT; the final aggregation pass states it explicitly.
    rust = ["cargo", "rustc", "-p", "anchor-plugins", "--lib", "--release",
            "--no-default-features", "--features", ",".join(profile.features)]
    completed = capture(*rust, "--", "-Ctarget-feature=-crt-static",
                        "--print", "native-static-libs")
    _, sep, libraries = completed.stderr.partition("native-static-libs: ")
    if not sep:
        raise SystemExit("launcher: cargo rustc did not report native static libraries")
    release_dir = cargo_target_dir() / "release"
    built = release_dir / ("anchor_plugins" + LIB_SUFFIX)
    if not built.is_file():
        built = release_dir / ("libanchor_plugins" + LIB_SUFFIX)
    if not built.is_file():
        raise SystemExit(f"launcher: missing staticlib {built}")
    staticlib = out / built.name
    shutil.copy2(built, staticlib)

    verify_staticlib_contents(profile, staticlib)
    flags, objects = compile_core(core, common, static=True)
    registry = out / "static_registry.c"
    registry.write_text(static_registry_source(profile), encoding="utf-8")
    registry_obj = out / "static_registry.o"
    run(clang_tool("clang"), *flags, *CFLAGS, "-c", registry, "-o", registry_obj)
    objects.append(registry_obj)
    objects.append(staticlib)

    for module in profile.modules:
        if module.kind not in ("c", "c++"):
            continue
        source = ROOT / module.source
        obj = out / (module.name + "_static.o")
        if module.kind == "c++":
            prebuilt = ensure_oxijolt_prebuilt("release")
            run(clang_tool("clang++"), *flags, "-std=c++20", "-DPLUGIN_STATIC",
                "-I", prebuilt / "include", "-c", source, "-o", obj)
        else:
            run(clang_tool("clang"), *flags, *CFLAGS, "-DPLUGIN_STATIC", "-c", source, "-o", obj)
        archive = out / ((module.archive or module.name) + LIB_SUFFIX)
        if archive.exists():
            archive.unlink()
        run(archive_tool(), "rcs", archive, obj)
        objects.append(archive)

    link = base_link(True)
    add_rust_native_libs(link, libraries)
    if any(module.kind == "c++" for module in profile.modules):
        link += jolt_libraries(ensure_oxijolt_prebuilt("release"))
    if WINDOWS:
        link += ["-Wl,/defaultlib:synchronization,/defaultlib:user32,/MANIFEST:EMBED",
                 "-Wl,/MANIFESTINPUT:" + str(core / "platform" / "win32" / "engine.manifest")]
    exe = out / ("launcher" + EXE)
    run(clang_tool("clang++"), "--target=" + TARGET, *objects, *link, "-o", exe)
    verify_profile_boundary(out, exe, profile)
    return exe


def verify_staticlib_contents(profile, staticlib):
    nm = nm_tool()
    if nm is None:
        return
    result = capture(str(nm), "--defined-only", str(staticlib))
    symbols = set()
    for line in result.stdout.splitlines():
        parts = line.split()
        if len(parts) >= 3 and parts[1] in ("T", "t") and parts[2].startswith(
            ("plugin_get_desc_", "plugin_launcher_bind_")
        ):
            symbols.add(parts[2])
    expected = set()
    for module in profile.modules:
        if module.kind != "rust":
            continue
        expected.add(module.descriptor)
        if module.bind:
            expected.add(module.bind)
    if symbols != expected:
        raise SystemExit(
            f"launcher: {profile.name} staticlib content mismatch: "
            f"expected {sorted(expected)}, got {sorted(symbols)}"
        )


def verify_profile_boundary(out, exe, profile):
    present = {module.name for module in profile.modules}
    forbidden = next(
        name for name in ("render", "editor", "winit", "window", "physics", "asset")
        if name not in present
    )
    manifest = out / "profile_boundary.manifest"
    manifest.write_text(
        "launcher 1\n"
        f"module runtime runtime{MODULE}\n"
        f"module {forbidden} forbidden{MODULE}\n"
        "require session launcher.entry 1 runtime\n"
        "entry session\n"
        "platform headless\n",
        encoding="utf-8",
    )
    result = subprocess.run(
        [str(exe), str(manifest)], cwd=ROOT, capture_output=True, text=True, timeout=15
    )
    manifest.unlink(missing_ok=True)
    if result.returncode == 0 or f"cannot load descriptor for {forbidden}" not in result.stderr:
        raise SystemExit(
            f"launcher: {profile.name} build unexpectedly contains {forbidden}: "
            f"exit {result.returncode}\n{result.stdout}{result.stderr}"
        )


def build_physics_cpp_dynamic(core, out, flags):
    prebuilt = ensure_oxijolt_prebuilt("debug")
    compiler = clang_tool("clang++")
    source = LAUNCHER / "plugins" / "physics" / "physics_cpp.cpp"
    obj = out / "physics_cpp.o"
    run(compiler, *flags, "-std=c++20", "-O2", "-DPLUGIN_BUILD",
        "-I", prebuilt / "include", "-c", source, "-o", obj)
    link = base_link(False)
    if WINDOWS:
        link += ["-Wl,/defaultlib:synchronization", "-Wl,/defaultlib:user32"]
    link += ["-shared", "-fuse-ld=lld"] if WINDOWS else ["-shared"]
    run(compiler, "--target=" + TARGET, obj, *jolt_libraries(prebuilt), *link,
        "-o", out / ("physics_cpp" + MODULE))


def build(core, out, static, test):
    clang = clang_tool("clang")
    clangxx = clang_tool("clang++") if test or static else None
    flags = common_flags(core, static)
    link = base_link(static)
    objects = []
    for source in [core / "engine_unity.c", *sorted((LAUNCHER / "src").glob("*.c"))]:
        obj = out / (source.stem + ".o")
        run(clang, *flags, *CFLAGS, "-DPROF_ENABLED=1", "-c", source, "-o", obj)
        objects.append(obj)

    build_fixtures = static or test
    if not static:
        window_plugin = LAUNCHER / "plugins" / "window" / "window.c"
        shared = ["-shared", "-DPLUGIN_BUILD"]
        if not WINDOWS:
            shared += ["-fPIC", "-fvisibility=hidden"]
        window_link = ["-fuse-ld=lld", "-Wl,/nodefaultlib:libcmt,/nodefaultlib:libcpmt,/defaultlib:msvcrt",
                       "-Wl,/defaultlib:user32", "-Wl,/defaultlib:gdi32"] if WINDOWS else ["-pthread", "-ldl"]
        run(clang, *flags, *CFLAGS, *shared, window_plugin, *window_link,
            "-o", out / ("window" + MODULE))
        build_physics_cpp_dynamic(core, out, flags)

    if build_fixtures:
        fixtures = LAUNCHER / "tests"
        modules = [
            ("independent", "independent.c", "independent", []),
            ("stateful", "provider.c", "stateful", []),
            ("test-platform", "platform.cpp", "platform", []),
            ("failing", "provider.c", "failing", ['-DTEST_PLUGIN_NAME="failing"', "-DTEST_FAIL_INIT"]),
        ]
        if not static:
            modules.append(("cyclic", "provider.c", "unused", ['-DTEST_DEP="mixed-entry"']))
        for name, source, symbol, defines in modules:
            cpp = source.endswith(".cpp")
            compiler = clangxx if cpp else clang
            language = ["-std=c++20"] if cpp else CFLAGS
            if static:
                if cpp:
                    # The C++ provider is compiled and linked as its own archive.
                    archive = build_cpp_archive(
                        out, flags, "cpp_backend", fixtures / source,
                        ["-DTEST_DESC=launcher_test_" + symbol + "_desc"],
                    )
                    objects.append(archive)
                else:
                    obj = out / (name + ".o")
                    run(compiler, *flags, *language, *defines, "-DPLUGIN_STATIC",
                        "-DTEST_DESC=launcher_test_" + symbol + "_desc", "-c", fixtures / source,
                        "-o", obj)
                    objects.append(obj)
            else:
                shared = ["-shared", "-DPLUGIN_BUILD"]
                if not WINDOWS:
                    shared += ["-fPIC", "-fvisibility=hidden"]
                run(compiler, *flags, *language, *defines, *shared, fixtures / source, *link,
                    "-o", out / (name + MODULE))

        rust = ["rustc", "--edition=2024", "--target", TARGET, "--crate-name", "launcher_mixed",
                "-Dwarnings", "-Cpanic=abort", "-Ctarget-feature=-crt-static", fixtures / "mixed.rs"]
        if WINDOWS:
            rust += ["-Clinker=" + str(clang_tool("lld-link"))]
        if static:
            archive = out / ("mixed-entry" + LIB_SUFFIX)
            completed = run(*rust, "-O", "--crate-type=staticlib", "--cfg=launcher_static",
                            "--print=native-static-libs", "-o", archive, capture_output=True, text=True)
            _, sep, libraries = completed.stderr.partition("native-static-libs: ")
            if not sep:
                raise SystemExit("launcher: rustc did not report native static libraries")
            objects.append(archive)
            add_rust_native_libs(link, libraries)
            obj = out / "static.o"
            run(clang, *flags, *CFLAGS, "-c", fixtures / "static.c", "-o", obj)
            objects.insert(0, obj)
        else:
            run(*rust, "--crate-type=cdylib", "-o", out / ("mixed-entry" + MODULE))

    if WINDOWS:
        link += ["-Wl,/defaultlib:synchronization,/defaultlib:user32,/MANIFEST:EMBED",
                 "-Wl,/MANIFESTINPUT:" + str(core / "platform" / "win32" / "engine.manifest")]
    exe = out / ("launcher" + EXE)
    run(clangxx if static else clang, "--target=" + TARGET, *objects, *link, "-o", exe)
    return exe


def require_launcher(core, out_root):
    exe = out_root / "dynamic" / ("launcher" + EXE)
    if not exe.is_file():
        exe = build(core, out_root / "dynamic", False, False)
    return exe


def main():
    parser = argparse.ArgumentParser(description="Build the c-engine launcher")
    parser.add_argument("--core", type=Path, default=ROOT.parent / "c-engine")
    parser.add_argument("--out", type=Path, default=ROOT / "target" / "launcher")
    parser.add_argument("--test", action="store_true", help="build and run dynamic and static ABI tests")
    parser.add_argument("--headless", action="store_true", help="run the runtime plugin through the dynamic launcher")
    parser.add_argument("--game", action="store_true", help="run the windowed game client through the dynamic launcher")
    parser.add_argument("--editor", action="store_true", help="run the editor through the dynamic launcher")
    parser.add_argument("--release", action="store_true",
                        help="build and test static release profile(s) instead of dynamic launcher")
    parser.add_argument("--profile", choices=sorted(PROFILES), action="append", dest="profiles",
                        help="release profile to build (may be repeated)")
    args = parser.parse_args()
    core = args.core.resolve()
    out_root = args.out.resolve()
    check_panic_unwind()
    check_core(core)

    if args.release or args.profiles:
        selected = list(args.profiles or [])
        if args.headless:
            selected.append("headless")
        if args.game:
            selected.append("game")
        if args.editor:
            selected.append("editor")
        if not selected and not args.test:
            selected = ["headless", "game", "editor"]
        ordered = []
        for name in selected:
            if name not in ordered:
                ordered.append(name)
        for profile_name in ordered:
            exe = build_profile_static(core, out_root, profile_name)
            print(exe, flush=True)
            if args.headless and profile_name == "headless":
                run(sys.executable, Path(__file__).with_name("headless.py"), "--launcher", exe,
                    "--release")
            if args.game and profile_name == "game":
                run(sys.executable, Path(__file__).with_name("game.py"), "--launcher", exe,
                    "--release")
            if args.editor and profile_name == "editor":
                run(sys.executable, Path(__file__).with_name("editor.py"), "--launcher", exe,
                    "--release")
        if args.test:
            for static in (False, True):
                out = out_root / ("static" if static else "dynamic")
                out.mkdir(parents=True, exist_ok=True)
                exe = build(core, out, static, True)
                print(exe, flush=True)
                run(sys.executable, Path(__file__).with_name("test.py"), exe, MODULE,
                    "static" if static else "dynamic")
            if not selected:
                for profile_name in ("headless", "game", "editor"):
                    exe = build_profile_static(core, out_root, profile_name)
                    print(exe, flush=True)
        return

    for static in ([False, True] if args.test else [False]):
        out = out_root / ("static" if static else "dynamic")
        out.mkdir(parents=True, exist_ok=True)
        exe = build(core, out, static, args.test)
        print(exe, flush=True)
        if args.test:
            run(sys.executable, Path(__file__).with_name("test.py"), exe, MODULE,
                "static" if static else "dynamic")
        if args.headless and not static:
            run("cargo", "build", "-p", "runtime", "--features", "empty-plugin")
            run("cargo", "build", "-p", "physics", "-p", "asset")
            run(sys.executable, Path(__file__).with_name("headless.py"), "--launcher", exe,
                "--runtime", ROOT / "target" / "debug" / ("runtime" + MODULE))
            run(sys.executable, Path(__file__).with_name("physics_cpp.py"), "--launcher", exe,
                "--physics-cpp", out / ("physics_cpp" + MODULE))
        if args.game and not static:
            run("cargo", "build", "-p", "runtime", "--features", "empty-plugin")
            run("cargo", "build", "-p", "physics", "-p", "asset", "-p", "render")
            run(sys.executable, Path(__file__).with_name("game.py"), "--launcher", exe)
        if args.editor and not static:
            run("cargo", "build", "-p", "runtime", "--features", "empty-plugin")
            run("cargo", "build", "-p", "physics", "-p", "asset",
                "-p", "render", "-p", "editor", "-p", "window")
            run(sys.executable, Path(__file__).with_name("editor.py"), "--launcher", exe)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        if error.stderr:
            print(error.stderr, file=sys.stderr)
        raise SystemExit(error.returncode)
