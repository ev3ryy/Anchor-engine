import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[2]
LAUNCHER = ROOT / "launcher"
CORE_REVISION = "69120b2968757421d2fbdd0496befeac5d9aaa49"
WINDOWS = sys.platform == "win32"
EXE = ".exe" if WINDOWS else ""
MODULE = ".dll" if WINDOWS else ".so"
TARGET = "x86_64-pc-windows-msvc" if WINDOWS else "x86_64-unknown-linux-gnu"


def run(*args, **kwargs):
    return subprocess.run(args, cwd=ROOT, check=True, **kwargs)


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


def check_core(core):
    revision = run("git", "-C", core, "rev-parse", "HEAD", capture_output=True, text=True).stdout.strip()
    if revision != CORE_REVISION:
        raise SystemExit(f"launcher: {core} is at {revision}; expected {CORE_REVISION}")
    if run("git", "-C", core, "status", "--porcelain", "--untracked-files=no",
           capture_output=True, text=True).stdout:
        raise SystemExit(f"launcher: {core} has tracked changes; use a clean checkout of {CORE_REVISION}")


def build(core, out, static, test):
    clang = clang_tool("clang")
    clangxx = clang_tool("clang++") if test or static else None
    flags = ["--target=" + TARGET, "-march=x86-64-v2", "-O2" if static else "-g",
             "-Wall", "-Wextra", "-Werror", "-I", core, "-I", LAUNCHER / "include",
             "-I", LAUNCHER / "src"]
    if WINDOWS:
        flags += ["-fms-runtime-lib=dll", "-D_CRT_SECURE_NO_WARNINGS"]
        link = ["-fuse-ld=lld", "-Wl,/nodefaultlib:libcmt,/nodefaultlib:libcpmt,/defaultlib:msvcrt"]
    else:
        flags += ["-pthread"]
        link = ["-pthread", "-ldl"]
    if static:
        flags += ["-DHOST_PLUGINS_STATIC", "-DNDEBUG"]
    cflags = ["-std=c11", "-Wpedantic", "-Wshadow", "-Wvla", "-Wstrict-prototypes", "-Wmissing-prototypes"]
    objects = []
    for source in [core / "engine_unity.c", *sorted((LAUNCHER / "src").glob("*.c"))]:
        obj = out / (source.stem + ".o")
        run(clang, *flags, *cflags, "-DPROF_ENABLED=1", "-c", source, "-o", obj)
        objects.append(obj)

    build_fixtures = static or test
    if not static:
        window_plugin = LAUNCHER / "plugins" / "window" / "window.c"
        shared = ["-shared", "-DPLUGIN_BUILD"]
        if not WINDOWS:
            shared += ["-fPIC", "-fvisibility=hidden"]
        window_link = ["-fuse-ld=lld", "-Wl,/nodefaultlib:libcmt,/nodefaultlib:libcpmt,/defaultlib:msvcrt",
                       "-Wl,/defaultlib:user32", "-Wl,/defaultlib:gdi32"] if WINDOWS else ["-pthread", "-ldl"]
        run(clang, *flags, *cflags, *shared, window_plugin, *window_link,
            "-o", out / ("window" + MODULE))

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
            language = ["-std=c++20"] if cpp else cflags
            if static:
                obj = out / (name + ".o")
                run(compiler, *flags, *language, *defines, "-DPLUGIN_STATIC",
                    "-DTEST_DESC=launcher_test_" + symbol + "_desc", "-c", fixtures / source, "-o", obj)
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
            archive = out / ("mixed-entry.lib" if WINDOWS else "libmixed-entry.a")
            completed = run(*rust, "-O", "--crate-type=staticlib", "--cfg=launcher_static",
                            "--print=native-static-libs", "-o", archive, capture_output=True, text=True)
            _, sep, libraries = completed.stderr.partition("native-static-libs: ")
            if not sep:
                raise SystemExit("launcher: rustc did not report native static libraries")
            objects.append(archive)
            for library in libraries.splitlines()[0].split():
                link += ["-Xlinker", library] if WINDOWS else [library]
            obj = out / "static.o"
            run(clang, *flags, *cflags, "-c", fixtures / "static.c", "-o", obj)
            objects.insert(0, obj)
        else:
            run(*rust, "--crate-type=cdylib", "-o", out / ("mixed-entry" + MODULE))

    if WINDOWS:
        link += ["-Wl,/defaultlib:synchronization,/defaultlib:user32,/MANIFEST:EMBED",
                 "-Wl,/MANIFESTINPUT:" + str(core / "platform" / "win32" / "engine.manifest")]
    exe = out / ("launcher" + EXE)
    run(clangxx if static else clang, "--target=" + TARGET, *objects, *link, "-o", exe)
    return exe


def main():
    parser = argparse.ArgumentParser(description="Build the c-engine launcher")
    parser.add_argument("--core", type=Path, default=ROOT.parent / "c-engine")
    parser.add_argument("--out", type=Path, default=ROOT / "target" / "launcher")
    parser.add_argument("--test", action="store_true", help="build and run dynamic and static ABI tests")
    parser.add_argument("--headless", action="store_true", help="run the runtime plugin through the dynamic launcher")
    parser.add_argument("--game", action="store_true", help="run the windowed game client through the dynamic launcher")
    args = parser.parse_args()
    core = args.core.resolve()
    check_core(core)
    for static in ([False, True] if args.test else [False]):
        out = args.out.resolve() / ("static" if static else "dynamic")
        out.mkdir(parents=True, exist_ok=True)
        exe = build(core, out, static, args.test)
        print(exe, flush=True)
        if args.test:
            run(sys.executable, Path(__file__).with_name("test.py"), exe, MODULE,
                "static" if static else "dynamic")
        if args.headless and not static:
            run("cargo", "build", "-p", "runtime", "-p", "physics", "-p", "asset")
            run(sys.executable, Path(__file__).with_name("headless.py"), "--launcher", exe,
                "--runtime", ROOT / "target" / "debug" / ("runtime" + MODULE))
        if args.game and not static:
            run("cargo", "build", "-p", "runtime", "-p", "physics", "-p", "asset", "-p", "render")
            run(sys.executable, Path(__file__).with_name("game.py"), "--launcher", exe)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        if error.stderr:
            print(error.stderr, file=sys.stderr)
        raise SystemExit(error.returncode)
