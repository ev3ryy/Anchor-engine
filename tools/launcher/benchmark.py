import argparse
import ctypes
import ctypes.wintypes as wt
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import threading
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from replay import content_revision, frame_ron, write_replay


ROOT = Path(__file__).resolve().parents[2]
CORE = ROOT.parent / "c-engine"
WINDOWS = sys.platform == "win32"
MODULE = ".dll" if WINDOWS else ".so"
EXE = ".exe" if WINDOWS else ""
TICK_NS = 1_000_000_000 // 64
BENCHMARK_REPORT_VERSION = 1


def run(*args, **kwargs):
    return subprocess.run(args, cwd=ROOT, check=True, **kwargs)


def capture(*args, **kwargs):
    result = subprocess.run(args, cwd=ROOT, capture_output=True, text=True, **kwargs)
    return result


def write(path: Path, text: str):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def command_output(args):
    candidates = [args]
    if WINDOWS and args[0] == "clang":
        candidates.append([r"C:\Program Files\LLVM\bin\clang.exe", *args[1:]])
    for command in candidates:
        try:
            result = capture(*command)
            if result.returncode == 0 and result.stdout.strip():
                return result.stdout.strip().splitlines()[0]
        except OSError:
            pass
    return "unavailable"


def git_info(path: Path):
    try:
        revision = capture("git", "-C", str(path), "rev-parse", "HEAD").stdout.strip()
        status = capture("git", "-C", str(path), "status", "--porcelain").stdout
        return {"revision": revision or "unavailable", "dirty": bool(status.strip())}
    except OSError:
        return {"revision": "unavailable", "dirty": None}


def gpu_info():
    if not WINDOWS:
        return []
    try:
        result = capture(
            "powershell",
            "-NoProfile",
            "-Command",
            "Get-CimInstance Win32_VideoController | ForEach-Object "
            "{ \"$($_.Name)|$($_.DriverVersion)\" }",
        )
        out = []
        if result.returncode == 0:
            for line in result.stdout.splitlines():
                if "|" in line:
                    name, driver = line.split("|", 1)
                    out.append({"name": name.strip(), "driver": driver.strip()})
        return out
    except OSError:
        return []


def file_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def project_artifact_hash(root: Path) -> str:
    digest = hashlib.sha256()
    files = []
    for directory, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(name for name in dirnames if name not in ("target", ".git"))
        for name in sorted(filenames):
            path = Path(directory) / name
            if path.is_file():
                files.append(path)
    files.sort(key=lambda path: path.relative_to(root).as_posix().encode("utf-8"))
    for path in files:
        rel = path.relative_to(root).as_posix().encode("utf-8")
        digest.update(len(rel).to_bytes(8, "little"))
        digest.update(rel)
        data = path.read_bytes()
        digest.update(len(data).to_bytes(8, "little"))
        digest.update(data)
    return digest.hexdigest()


# ---- process monitoring -------------------------------------------------

class ProcessMemoryCounters(ctypes.Structure):
    _fields_ = [
        ("cb", wt.DWORD),
        ("PageFaultCount", wt.DWORD),
        ("PeakWorkingSetSize", ctypes.c_size_t),
        ("WorkingSetSize", ctypes.c_size_t),
        ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
        ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
        ("PagefileUsage", ctypes.c_size_t),
        ("PeakPagefileUsage", ctypes.c_size_t),
    ]


if WINDOWS:
    _K32 = ctypes.WinDLL("kernel32", use_last_error=True)
    _PSAPI = ctypes.WinDLL("psapi", use_last_error=True)
    _K32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
    _K32.OpenProcess.restype = wt.HANDLE
    _K32.CloseHandle.argtypes = [wt.HANDLE]
    _PSAPI.GetProcessMemoryInfo.argtypes = [
        wt.HANDLE,
        ctypes.POINTER(ProcessMemoryCounters),
        wt.DWORD,
    ]
    _K32.GetProcessTimes.argtypes = [wt.HANDLE] + [ctypes.POINTER(wt.FILETIME)] * 4


def process_rss(handle) -> tuple[int, int] | None:
    if not WINDOWS or not handle:
        return None
    counters = ProcessMemoryCounters()
    counters.cb = ctypes.sizeof(counters)
    if not _PSAPI.GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.cb):
        return None
    return int(counters.WorkingSetSize), int(counters.PeakWorkingSetSize)


def process_cpu_ms(pid: int) -> float | None:
    if not WINDOWS:
        return None
    handle = _K32.OpenProcess(0x1000, False, pid)
    if not handle:
        return None
    try:
        creation = wt.FILETIME()
        exit_time = wt.FILETIME()
        kernel = wt.FILETIME()
        user = wt.FILETIME()
        if not _K32.GetProcessTimes(
            handle,
            ctypes.byref(creation),
            ctypes.byref(exit_time),
            ctypes.byref(kernel),
            ctypes.byref(user),
        ):
            return None
        k = (int(kernel.dwHighDateTime) << 32) | int(kernel.dwLowDateTime)
        u = (int(user.dwHighDateTime) << 32) | int(user.dwLowDateTime)
        return (k + u) / 10_000.0
    finally:
        _K32.CloseHandle(handle)


def run_process(command, *, env=None, timeout=120, metrics_path=None, output_path=None):
    """Run a benchmark process, timestamps lifecycle markers and samples process RSS."""
    full_env = os.environ.copy()
    if env:
        full_env.update(env)
    start = time.monotonic()
    proc = subprocess.Popen(
        [str(part) for part in command],
        cwd=ROOT,
        env=full_env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        bufsize=1,
    )
    lifecycle = []
    stdout_lines = []
    stderr_lines = []
    warmup_seen = threading.Event()
    rss_samples = []
    stop_sampling = threading.Event()
    process_handle = None
    if WINDOWS:
        process_handle = _K32.OpenProcess(0x1000 | 0x0010, False, proc.pid)

    def read_stdout():
        if proc.stdout is None:
            return
        for line in proc.stdout:
            at = (time.monotonic() - start) * 1000.0
            stdout_lines.append(line.rstrip("\r\n"))
            if line.startswith("runtime lifecycle "):
                try:
                    event = json.loads(line[len("runtime lifecycle "):])
                    lifecycle.append({"at_ms": at, **event})
                    if event.get("event") == "warmup_complete":
                        warmup_seen.set()
                except json.JSONDecodeError:
                    pass

    def read_stderr():
        if proc.stderr is None:
            return
        for line in proc.stderr:
            stderr_lines.append(line.rstrip("\r\n"))

    def sample_memory():
        while not stop_sampling.is_set():
            if process_handle:
                sample = process_rss(process_handle)
                if sample is not None:
                    rss_samples.append((time.monotonic() - start, sample[0], sample[1]))
                    if warmup_seen.is_set() and "after_warmup" not in sample_memory.__dict__:
                        sample_memory.after_warmup = sample[0]  # type: ignore[attr-defined]
            stop_sampling.wait(0.002)

    reader = threading.Thread(target=read_stdout, daemon=True)
    err_reader = threading.Thread(target=read_stderr, daemon=True)
    sampler = threading.Thread(target=sample_memory, daemon=True)
    reader.start()
    err_reader.start()
    sampler.start()
    exit_code = None
    try:
        exit_code = proc.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5)
        raise
    finally:
        stop_sampling.set()
        sampler.join(timeout=1)
        reader.join(timeout=2)
        err_reader.join(timeout=2)
        if process_handle:
            _K32.CloseHandle(process_handle)
    wall_ms = (time.monotonic() - start) * 1000.0
    lifecycle_summary = {}
    for item in lifecycle:
        name = item.get("event")
        if name and name not in lifecycle_summary:
            lifecycle_summary[name] = item.get("at_ms")
    peak_rss = max((sample[2] for sample in rss_samples), default=0)
    rss_after_warmup = getattr(sample_memory, "after_warmup", None)
    if rss_after_warmup is None and rss_samples:
        rss_after_warmup = rss_samples[0][1]
    metrics = None
    if metrics_path and metrics_path.is_file():
        try:
            metrics = json.loads(metrics_path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            metrics = None
    if output_path:
        write(
            output_path,
            json.dumps(
                {
                    "command": [str(part) for part in command],
                    "stdout": stdout_lines,
                    "stderr": stderr_lines,
                    "lifecycle": lifecycle,
                },
                indent=2,
            ),
        )
    return {
        "exit_code": exit_code,
        "wall_ms": wall_ms,
        "stdout": stdout_lines,
        "stderr": stderr_lines,
        "lifecycle": lifecycle_summary,
        "rss_after_warmup_bytes": rss_after_warmup,
        "peak_rss_bytes": peak_rss,
        "metrics": metrics,
    }


# ---- summary statistics -------------------------------------------------

def summarize(values):
    values = [float(value) for value in values if value is not None]
    if not values:
        return None
    ordered = sorted(values)
    n = len(ordered)

    def percentile(fraction):
        rank = (n - 1) * fraction
        low = math.floor(rank)
        high = math.ceil(rank)
        if low == high:
            return ordered[low]
        weight = rank - low
        return ordered[low] * (1.0 - weight) + ordered[high] * weight

    mean = statistics.fmean(values)
    variance = statistics.variance(values) if n > 1 else 0.0
    return {
        "n": n,
        "min": ordered[0],
        "p50": percentile(0.50),
        "p95": percentile(0.95),
        "p99": percentile(0.99),
        "max": ordered[-1],
        "mean": mean,
        "variance": variance,
        "stddev": math.sqrt(variance),
        "cv": (math.sqrt(variance) / mean) if mean else None,
    }


def flatten_numeric(value, prefix="", out=None):
    if out is None:
        out = {}
    if isinstance(value, dict):
        for key, item in value.items():
            flatten_numeric(item, f"{prefix}.{key}" if prefix else key, out)
    elif isinstance(value, (int, float)) and not isinstance(value, bool):
        out[prefix] = value
    return out


def summarize_metrics(metrics: dict, warmup: int):
    frames = metrics.get("frames", [])
    measured = frames[warmup:] if len(frames) > warmup else frames
    per_metric = {}
    for frame in measured:
        for key, value in flatten_numeric(frame).items():
            per_metric.setdefault(key, []).append(value)
    summary = {key: summarize(values) for key, values in sorted(per_metric.items())}
    return {
        "measured_frames": len(measured),
        "warmup_frames": warmup,
        "lifecycle": metrics.get("lifecycle", {}),
        "summary": summary,
    }


def lifecycle_timings(result):
    lifecycle = result.get("lifecycle") or {}
    entry = lifecycle.get("entry_initialized")
    submitted = lifecycle.get("first_frame_submitted")
    presented = lifecycle.get("first_frame_presented")
    warmup = lifecycle.get("warmup_complete")
    return {
        "spawn_to_entry_initialized_ms": entry,
        "spawn_to_first_frame_submitted_ms": submitted,
        "spawn_to_first_frame_presented_ms": presented,
        "spawn_to_warmup_complete_ms": warmup,
    }


# ---- fixtures and replay ------------------------------------------------

def write_project(root: Path, scene_name: str, objects: int, assets: bool):
    if root.exists():
        shutil.rmtree(root)
    write(
        root / "project.ron",
        """(version: 1, name: "benchmark", start_scene: "scenes/main.ron",
            scripts: "scripts", assets: "assets",
            rust: (package: "", bin: ""),
            game: Some((scripts_enabled: true, max_step_ms: 8.0, memory_limit_mb: 64, seed: 1)),
            editor: "editor.ron", engine: "engine.ron")
""",
    )
    write(
        root / "scripts/game.luau",
        "local Game = {}\nfunction Game.update(world, dt) end\nreturn Game\n",
    )
    write(
        root / "scenes/materials/white.mat.ron",
        '(guid: "99999999-9999-4999-8999-999999999999", color: (0.9, 0.9, 0.9, 1.0), '
        "metallic: 0.0, roughness: 0.7)\n",
    )
    nodes = [
        """        (id: 0, name: Some("Ground"),
         transform: (translation: (0.0, -0.5, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (20.0, 1.0, 20.0)),
         mesh: Some((primitive: cube, material: "99999999-9999-4999-8999-999999999999")),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: world)),
         rigid_body: Some((motion: static)))"""
    ]
    id = 1
    for index in range(objects):
        grid = int(math.sqrt(objects)) + 1
        x = (index % grid - grid / 2) * 1.5
        z = (index // grid - grid / 2) * 1.5
        y = 2.0 + (index % 4) * 1.2
        nodes.append(
            f"""        (id: {id}, name: Some("Prop{index}"),
         transform: (translation: ({x}, {y}, {z}), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         mesh: Some((primitive: cube, material: "99999999-9999-4999-8999-999999999999")),
         collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: prop)),
         rigid_body: Some((motion: dynamic)))"""
        )
        id += 1
    nodes.append(
        f"""        (id: {id}, name: Some("Camera"),
         transform: (translation: (0.0, 5.0, 16.0), rotation: (-0.25, 0.0, 0.0, 0.9682458), scale: (1.0, 1.0, 1.0)),
         camera: Some((fov_y: 1.0, near: 0.1, far: 200.0)))"""
    )
    camera_id = id
    id += 1
    nodes.append(
        f"""        (id: {id}, name: Some("Sun"),
         transform: (translation: (0.0, 0.0, 0.0), rotation: (-0.70710678, 0.0, 0.0, 0.70710678), scale: (1.0, 1.0, 1.0)),
         light: Some((color: (1.0, 0.96, 0.9), intensity: 3.0, kind: directional)))"""
    )
    id += 1
    nodes.append(
        f"""        (id: {id}, name: Some("Environment"),
         transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
         environment: Some((sky: (0.06, 0.09, 0.15), ground: (0.03, 0.03, 0.035), ambient_intensity: 0.5)))"""
    )
    materials = (
        '    materials: {\n        "99999999-9999-4999-8999-999999999999": "materials/white.mat.ron",\n    },\n'
        if assets
        else ""
    )
    write(
        root / "scenes/main.ron",
        "(\n"
        '    guid: "00000000-0000-4000-8000-00000000b001",\n'
        + materials
        + "    nodes: [\n"
        + ",\n".join(nodes)
        + "\n    ],\n"
        + f"    game_camera: Some({camera_id}),\n"
        + ")\n",
    )
    return root


def write_frame_replay(path: Path, project: Path, dt_ns: int, total_frames: int):
    frames = [frame_ron(dt_ns) for _ in range(total_frames)]
    revision = content_revision(project.parent)
    write_replay(
        path,
        project,
        seed=1,
        mode="provider",
        frames=frames,
        stop_frames=len(frames),
        revision=revision,
        diagnostics=False,
    )
    return path


# ---- build and manifests ------------------------------------------------

def ensure_dirs(out: Path):
    for name in ("modules", "alloc_modules", "raw", "reports", "fixtures", "replays", "manifests"):
        (out / name).mkdir(parents=True, exist_ok=True)


def copy_module(source: Path, dest: Path):
    if not source.is_file():
        raise SystemExit(f"benchmark: missing binary {source}")
    shutil.copy2(source, dest)


def build_normal(binaries, out: Path, need_render: bool):
    launcher = binaries["launcher"]
    if not launcher.is_file() or not binaries["window_c"].is_file():
        run(sys.executable, ROOT / "tools" / "launcher" / "build.py")
    modules = out / "modules"
    run("cargo", "build", "-p", "runtime", "--features", "empty-plugin")
    copy_module(
        ROOT / "target" / "debug" / ("runtime" + MODULE),
        modules / ("runtime" + MODULE),
    )
    packages = ["physics", "asset"]
    if need_render:
        packages += ["render", "editor", "window"]
    for package in packages:
        run("cargo", "build", "-p", package)
        name = "winit" if package == "window" else package
        copy_module(
            ROOT / "target" / "debug" / (package + MODULE),
            modules / (name + MODULE),
        )
    if need_render:
        copy_module(binaries["window_c"], modules / ("window" + MODULE))
    # Disable Tracy for the old host too, so old/new benchmark features match.
    run("cargo", "build", "-p", "engine", "--no-default-features")
    return modules


def build_alloc_modules(binaries, out: Path):
    modules = out / "alloc_modules"
    run("cargo", "build", "-p", "runtime", "--features", "empty-plugin,alloc-metrics")
    for package in ["physics", "asset", "render", "editor", "window"]:
        run("cargo", "build", "-p", package, "--features", "alloc-metrics")
        name = "winit" if package == "window" else package
        copy_module(ROOT / "target" / "debug" / (package + MODULE), modules / (name + MODULE))
    copy_module(binaries["window_c"], modules / ("window" + MODULE))
    run("cargo", "build", "-p", "engine", "--no-default-features", "--features", "alloc-metrics")
    copy_module(ROOT / "target" / "debug" / ("engine" + EXE), modules / ("engine_alloc" + EXE))
    return modules


def manifest_text(modules: Path, name: str, module_names, roles, *, platform: str, args: str):
    lines = ["launcher 1"]
    for module in module_names:
        lines.append(f"module {module} {module}{MODULE}")
    for role in roles:
        lines.append(f"require {role[0]} {role[1]} {role[2]} {role[3]}")
    lines.append("entry session")
    lines.append(f"platform {platform}")
    lines.append(f"args {args}")
    path = modules / (name + ".manifest")
    write(path, "\n".join(lines) + "\n")
    return path


ROLE_SESSION = ("session", "launcher.entry", 1, "runtime")
ROLE_SCENE = ("scene", "anchor.scene", 1, "runtime")
ROLE_PHYSICS = ("physics", "anchor.physics", 1, "physics")
ROLE_ASSET = ("asset", "anchor.asset", 1, "asset")
ROLE_RENDER = ("render", "anchor.render", 1, "render")
ROLE_EDITOR = ("editor", "anchor.editor", 1, "editor")
ROLE_WINDOW_C = ("window", "launcher.platform", 1, "window")
ROLE_WINDOW_WINIT = ("window", "launcher.platform", 1, "winit")


# ---- case execution -----------------------------------------------------

def closure_info(binaries, modules: Path, module_names, path_kind: str):
    files = []
    if path_kind == "launcher":
        files.append(binaries["launcher"])
        for name in module_names:
            files.append(modules / (name + MODULE))
        files = list(dict.fromkeys(files))
    else:
        files = [binaries["engine_alloc"] if "alloc_modules" in str(modules) else binaries["engine"]]
    unique = []
    seen = set()
    for path in files:
        if path not in seen:
            seen.add(path)
            unique.append(path)
    combined = hashlib.sha256()
    file_entries = []
    for path in unique:
        sha = file_sha256(path)
        combined.update(sha.encode("ascii"))
        file_entries.append({"path": str(path), "bytes": path.stat().st_size, "sha256": sha})
    return {
        "files": file_entries,
        "sha256": combined.hexdigest(),
        "closure_bytes": sum(path.stat().st_size for path in unique),
    }


def metrics_report_path(out: Path, case_name: str, repeat: int) -> Path:
    return out / "reports" / f"{case_name}-r{repeat}.json"


def alloc_report_path(out: Path, case_name: str, repeat: int) -> Path:
    return out / "reports" / f"{case_name}-alloc-r{repeat}.jsonl"


def read_alloc_report(path: Path):
    entries = {}
    if not path.is_file():
        return []
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            item = json.loads(line)
        except json.JSONDecodeError:
            continue
        plugin = item.get("plugin", "unknown")
        entries[plugin] = item
    return [entries[name] for name in sorted(entries)]


def make_case(name, *, path_kind, mode, scene, prep, assets, tick_load, warmup,
              repeats, launch, functional_parity=True, notes=None):
    return {
        "name": name,
        "path": path_kind,
        "mode": mode,
        "scene": scene,
        "provider": "rust",
        "link": "dynamic" if path_kind == "launcher" else "single_process",
        "prep_mode": prep,
        "assets": assets,
        "tick_load": tick_load,
        "warmup": warmup,
        "repeats_requested": repeats,
        "launch": launch,
        "functional_parity": functional_parity,
        "notes": notes or [],
    }


def summarize_case(case, results, repeats):
    repeat_summaries = []
    pooled = {}
    metric_keys = []
    for repeat in results:
        metrics = repeat.get("metrics")
        if metrics:
            summary = summarize_metrics(metrics, case["warmup"])
            repeat["internal"] = summary
            for key, stats in summary["summary"].items():
                if stats:
                    pooled.setdefault(key, []).extend(
                        []  # pooled stats are summarized from per-repeat stats below
                    )
                    metric_keys.append(key)
        repeat_summaries.append(repeat)
    for key in sorted(set(metric_keys)):
        p50s = []
        for repeat in results:
            stats = repeat.get("internal", {}).get("summary", {}).get(key)
            if stats:
                p50s.append(stats["p50"])
        pooled[key] = {
            "repeat_p50s": p50s,
            "repeat_p50_summary": summarize(p50s),
        }
    return {
        **case,
        "repeats": repeat_summaries,
        "pooled_by_repeat_p50": pooled,
    }


def run_headless_cases(out, binaries, modules, fixtures, replays, *, quick, warmup, frames, repeats):
    cases = []
    dt_by_ticks = {0: 0, 1: TICK_NS, 2: 2 * TICK_NS}
    scenes = ["light"] if quick else ["light", "heavy"]
    ticks = [0, 1] if quick else [0, 1, 2]
    assets_modes = [False] if quick else [False, True]
    for scene in scenes:
        project = fixtures[scene]
        for tick_load in ticks:
            dt_ns = dt_by_ticks[tick_load]
            replay = replays[f"{scene}-tick{tick_load}"]
            # Old host: legacy path, in-process Rust physics, headless replay.
            case_name = f"headless-old-{scene}-tick{tick_load}"
            case = make_case(
                case_name, path_kind="old", mode="headless", scene=scene,
                prep="legacy", assets="legacy", tick_load=tick_load,
                warmup=warmup, repeats=repeats,
                launch={"replay": str(replay), "frames": warmup + frames,
                        "dt_ns": dt_ns, "scheduling": "replay_loop"},
            )
            results = []
            for repeat in range(repeats):
                report = metrics_report_path(out, case_name, repeat)
                result = run_process(
                    [binaries["engine"], "--replay", replay,
                     "--metrics", report, "--metrics-warmup", warmup],
                    metrics_path=report,
                    output_path=out / "raw" / f"{case_name}-r{repeat}.cmd.json",
                )
                assert result["exit_code"] == 0, (case_name, result["stderr"])
                result["timings"] = lifecycle_timings(result)
                result["metrics_path"] = str(report)
                results.append(result)
            cases.append(summarize_case(case, results, repeats))
            # Launcher with Rust physics plugin and optional background asset service.
            for assets in assets_modes:
                assets_label = "assets" if assets else "no-assets"
                case_name = f"headless-launcher-{scene}-tick{tick_load}-{assets_label}"
                module_names = ["runtime", "physics"] + (["asset"] if assets else [])
                roles = [ROLE_SESSION, ROLE_SCENE, ROLE_PHYSICS] + ([ROLE_ASSET] if assets else [])
                # Build per-case manifest with a per-repeat metrics path.
                results = []
                for repeat in range(repeats):
                    report = metrics_report_path(out, case_name, repeat)
                    manifest = manifest_text(
                        modules,
                        f"{case_name}-r{repeat}",
                        module_names,
                        roles,
                        platform="headless",
                        args=f'--game --replay "{replay}" --metrics "{report}" '
                        f"--metrics-warmup {warmup}",
                    )
                    result = run_process(
                        [binaries["launcher"], manifest],
                        metrics_path=report,
                        output_path=out / "raw" / f"{case_name}-r{repeat}.cmd.json",
                    )
                    assert result["exit_code"] == 0, (case_name, result["stderr"])
                    result["timings"] = lifecycle_timings(result)
                    result["metrics_path"] = str(report)
                    results.append(result)
                case = make_case(
                    case_name, path_kind="launcher", mode="headless", scene=scene,
                    prep="serial", assets=assets, tick_load=tick_load,
                    warmup=warmup, repeats=repeats,
                    launch={"replay": str(replay), "frames": warmup + frames,
                            "dt_ns": dt_ns, "scheduling": "launcher_headless_loop",
                            "modules": module_names},
                )
                cases.append(summarize_case(case, results, repeats))
    return cases


def run_game_cases(out, binaries, modules, fixtures, *, quick, warmup, frames, repeats):
    cases = []
    dt_by_ticks = {0: 0, 1: TICK_NS, 2: 2 * TICK_NS}
    scenes = ["light"] if quick else ["light", "heavy"]
    ticks = [1] if quick else [0, 1, 2]
    preps = ["serial", "jobs"]
    assets_modes = [False, True] if quick else [False, True]
    for scene in scenes:
        project = fixtures[scene]
        project_file = project / "project.ron"
        for tick_load in ticks:
            dt_ns = dt_by_ticks[tick_load]
            old_name = f"game-old-{scene}-tick{tick_load}"
            case = make_case(
                old_name, path_kind="old", mode="game", scene=scene,
                prep="legacy", assets="legacy", tick_load=tick_load,
                warmup=warmup, repeats=repeats,
                launch={"project": str(project_file), "frames": warmup + frames,
                        "dt_ns": dt_ns, "scheduling": "on_demand_event_loop"},
            )
            results = []
            for repeat in range(repeats):
                report = metrics_report_path(out, old_name, repeat)
                baseline = out / "raw" / f"{old_name}-baseline-r{repeat}.json"
                result = run_process(
                    [binaries["engine"], "--game", "--project", project_file,
                     "--metrics", report, "--metrics-warmup", warmup,
                     "--fixed-dt-ns", dt_ns],
                    env={
                        "ANCHOR_BASELINE_REPORT": str(baseline),
                        "ANCHOR_BASELINE_FRAMES": str(frames),
                        "ANCHOR_BASELINE_WARMUP": str(warmup),
                    },
                    metrics_path=report,
                    output_path=out / "raw" / f"{old_name}-r{repeat}.cmd.json",
                )
                assert result["exit_code"] == 0, (old_name, result["stderr"])
                result["timings"] = lifecycle_timings(result)
                result["metrics_path"] = str(report)
                results.append(result)
            cases.append(summarize_case(case, results, repeats))
            for assets in assets_modes:
                assets_label = "assets" if assets else "no-assets"
                module_names = ["runtime", "physics", "render", "window"] + (
                    ["asset"] if assets else []
                )
                roles = [ROLE_SESSION, ROLE_SCENE, ROLE_PHYSICS, ROLE_RENDER, ROLE_WINDOW_C] + (
                    [ROLE_ASSET] if assets else []
                )
                for prep in (["serial"] if quick else preps):
                    case_name = f"game-launcher-{scene}-tick{tick_load}-{prep}-{assets_label}"
                    results = []
                    for repeat in range(repeats):
                        report = metrics_report_path(out, case_name, repeat)
                        manifest = manifest_text(
                            modules,
                            f"{case_name}-r{repeat}",
                            module_names,
                            roles,
                            platform="window",
                            args=f'--game --project "{project_file}" --frames {warmup + frames} '
                            f"--fixed-dt-ns {dt_ns} --frame-prep {prep} --metrics \"{report}\" "
                            f"--metrics-warmup {warmup}",
                        )
                        result = run_process(
                            [binaries["launcher"], manifest],
                            metrics_path=report,
                            output_path=out / "raw" / f"{case_name}-r{repeat}.cmd.json",
                        )
                        assert result["exit_code"] == 0, (case_name, result["stderr"])
                        result["timings"] = lifecycle_timings(result)
                        result["metrics_path"] = str(report)
                        results.append(result)
                    case = make_case(
                        case_name, path_kind="launcher", mode="game", scene=scene,
                        prep=prep, assets=assets, tick_load=tick_load,
                        warmup=warmup, repeats=repeats,
                        launch={"project": str(project_file), "frames": warmup + frames,
                                "dt_ns": dt_ns, "scheduling": "polling_window_loop",
                                "modules": module_names},
                    )
                    cases.append(summarize_case(case, results, repeats))
    return cases


def run_editor_cases(out, binaries, modules, fixtures, *, quick, warmup, frames, repeats):
    cases = []
    scenes = ["light"] if quick else ["light", "heavy"]
    for scene in scenes:
        project = fixtures[scene]
        project_file = project / "project.ron"
        for platform_name in (["window"] if quick else ["headless", "window"]):
            windowed = platform_name == "window"
            module_names = ["runtime", "physics", "asset", "render", "editor"]
            roles = [ROLE_SESSION, ROLE_SCENE, ROLE_PHYSICS, ROLE_ASSET, ROLE_RENDER, ROLE_EDITOR]
            if windowed:
                module_names.append("winit")
                roles.append(ROLE_WINDOW_WINIT)
            case_name = f"editor-launcher-{scene}-{platform_name}"
            results = []
            for repeat in range(repeats):
                report = metrics_report_path(out, case_name, repeat)
                manifest = manifest_text(
                    modules,
                    f"{case_name}-r{repeat}",
                    module_names,
                    roles,
                    platform=platform_name,
                    args=f'--editor --project "{project_file}" --frames {warmup + frames} '
                    f"--fixed-dt-ns 0 --frame-prep serial --metrics \"{report}\" "
                    f"--metrics-warmup {warmup}",
                )
                result = run_process(
                    [binaries["launcher"], manifest],
                    metrics_path=report,
                    output_path=out / "raw" / f"{case_name}-r{repeat}.cmd.json",
                )
                assert result["exit_code"] == 0, (case_name, result["stderr"])
                result["timings"] = lifecycle_timings(result)
                result["metrics_path"] = str(report)
                results.append(result)
            case = make_case(
                case_name, path_kind="launcher", mode="editor", scene=scene,
                prep="serial", assets=True, tick_load=0,
                warmup=warmup, repeats=repeats,
                launch={"project": str(project_file), "frames": warmup + frames,
                        "dt_ns": 0, "scheduling": "polling_window_loop" if windowed else "headless_loop",
                        "modules": module_names},
                functional_parity=not windowed,
                notes=[
                    "editor runtime = phases.*; scene model/UI conversion = phases.editor_ms; "
                    "presentation = render phases when platform=window"
                ],
            )
            cases.append(summarize_case(case, results, repeats))
    return cases


def run_scheduling_idle(out, binaries, modules, fixtures, repeats=1):
    """Idle CPU comparison of stopped old editor and launcher editor (both windowed)."""
    project_file = fixtures["light"] / "project.ron"
    results = []
    # Old editor on-demand loop: leave it open without a baseline report and sample CPU time.
    for path_name in ("old", "launcher"):
        samples = []
        for repeat in range(repeats):
            report = metrics_report_path(out, f"idle-{path_name}", repeat)
            if path_name == "launcher":
                manifest = manifest_text(
                    modules,
                    f"idle-{path_name}-r{repeat}",
                    ["runtime", "physics", "asset", "render", "editor", "winit"],
                    [ROLE_SESSION, ROLE_SCENE, ROLE_PHYSICS, ROLE_ASSET, ROLE_RENDER, ROLE_EDITOR,
                     ROLE_WINDOW_WINIT],
                    platform="window",
                    args=f'--editor --project "{project_file}" --metrics "{report}"',
                )
                command = [str(binaries["launcher"]), str(manifest)]
            else:
                command = [
                    str(binaries["engine"]), "--project", str(project_file),
                    "--metrics", str(report),
                ]
            proc = subprocess.Popen(
                command,
                cwd=ROOT,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            try:
                time.sleep(1.2)
                if proc.poll() is not None:
                    samples.append({"error": f"exited early ({proc.returncode})"})
                    continue
                cpu_before = process_cpu_ms(proc.pid)
                time.sleep(1.0)
                cpu_after = process_cpu_ms(proc.pid)
                samples.append(
                    {
                        "idle_cpu_ms_per_s": None
                        if cpu_before is None or cpu_after is None
                        else (cpu_after - cpu_before),
                        "windowed": True,
                    }
                )
            finally:
                proc.kill()
                proc.wait(timeout=5)
        results.append({"path": path_name, "samples": samples})
    return {
        "idle_cpu": results,
        "wakeups": {
            "value": None,
            "reason": "Windows public process APIs do not expose idle wakeup counts; "
            "requires ETW or a platform input/scheduling harness.",
        },
        "input_to_frame_latency": {
            "value": None,
            "reason": "Deterministic replay has no wall-clock input arrival; measured by "
            "input_parity harness in stage 2.",
        },
    }


def run_allocation_cases(out, alloc_modules, fixtures, replays, binaries, *, warmup, repeats):
    allocations = []
    project_file = fixtures["light"] / "project.ron"
    replay = replays["light-tick1"]
    # Launcher editor windowed profiling run loads every Rust plugin (including winit).
    launcher_entries = []
    for repeat in range(repeats):
        alloc_file = alloc_report_path(out, "alloc-launcher", repeat)
        if alloc_file.exists():
            alloc_file.unlink()
        report = metrics_report_path(out, "alloc-launcher", repeat)
        manifest = manifest_text(
            alloc_modules,
            f"alloc-launcher-r{repeat}",
            ["runtime", "physics", "asset", "render", "editor", "winit"],
            [ROLE_SESSION, ROLE_SCENE, ROLE_PHYSICS, ROLE_ASSET, ROLE_RENDER, ROLE_EDITOR,
             ROLE_WINDOW_WINIT],
            platform="window",
            args=f'--editor --project "{project_file}" --frames {warmup + 5} '
            f"--fixed-dt-ns 0 --frame-prep serial --metrics \"{report}\" "
            f"--metrics-warmup {warmup}",
        )
        result = run_process(
            [binaries["launcher"], manifest],
            env={"ANCHOR_ALLOC_REPORT": str(alloc_file)},
            metrics_path=report,
            output_path=out / "raw" / f"alloc-launcher-r{repeat}.cmd.json",
        )
        assert result["exit_code"] == 0, ("alloc-launcher", result["stderr"])
        launcher_entries.append(
            {
                "repeat": repeat,
                "report": str(alloc_file),
                "plugins": read_alloc_report(alloc_file),
                "timings": lifecycle_timings(result),
            }
        )
    allocations.append(
        {
            "path": "launcher",
            "profile_features": {"tracy": False, "alloc_metrics": True},
            "reports": launcher_entries,
            "process_wide_total": None,
            "process_wide_note": "Per-plugin counts live in each module's global allocator scope; "
            "the C launcher has no process-wide allocation event hook. RSS/peak RSS are reported "
            "separately on the process repeats.",
        }
    )
    engine_entries = []
    # Editor runs above may have persisted editor.ron/engine.ron in the fixture; refresh the
    # replay content revision before the old-host replay validates it.
    if replay.is_file():
        write_frame_replay(replay, project_file, TICK_NS, warmup + 5)
    alloc_engine = alloc_modules / ("engine_alloc" + EXE)
    if engine_alloc_exists := alloc_engine.is_file():
        for repeat in range(repeats):
            alloc_file = alloc_report_path(out, "alloc-old-engine", repeat)
            if alloc_file.exists():
                alloc_file.unlink()
            report = metrics_report_path(out, "alloc-old-engine", repeat)
            result = run_process(
                [alloc_engine, "--replay", replay, "--metrics", report,
                 "--metrics-warmup", warmup],
                env={"ANCHOR_ALLOC_REPORT": str(alloc_file)},
                metrics_path=report,
                output_path=out / "raw" / f"alloc-old-engine-r{repeat}.cmd.json",
            )
            assert result["exit_code"] == 0, ("alloc-old-engine", result["stderr"])
            engine_entries.append(
                {
                    "repeat": repeat,
                    "report": str(alloc_file),
                    "plugins": read_alloc_report(alloc_file),
                    "timings": lifecycle_timings(result),
                }
            )
    allocations.append(
        {
            "path": "old",
            "profile_features": {"tracy": False, "alloc_metrics": True},
            "reports": engine_entries,
            "process_wide_total": None,
            "process_wide_note": "Old host is one process-wide Rust allocator scope; the report "
            "is labeled plugin=engine and is not a per-plugin sum of the launcher modules.",
            "engine_alloc_built": engine_alloc_exists,
        }
    )
    return allocations


def main():
    parser = argparse.ArgumentParser(description="Benchmark old host and launcher paths")
    parser.add_argument("--out", type=Path, default=ROOT / "target" / "launcher" / "benchmark")
    parser.add_argument("--frames", type=int, default=45)
    parser.add_argument("--warmup", type=int, default=8)
    parser.add_argument("--repeats", type=int, default=2)
    parser.add_argument("--quick", action="store_true")
    parser.add_argument(
        "--suite",
        default="headless,game,editor,scheduling,allocation",
        help="comma-separated subset of headless,game,editor,scheduling,allocation",
    )
    parser.add_argument("--skip-allocation", action="store_true")
    parser.add_argument("--launcher", type=Path,
                        default=ROOT / "target" / "launcher" / "dynamic" / ("launcher" + EXE))
    parser.add_argument("--engine", type=Path, default=ROOT / "target" / "debug" / ("engine" + EXE))
    parser.add_argument("--window", type=Path,
                        default=ROOT / "target" / "launcher" / "dynamic" / ("window" + MODULE))
    args = parser.parse_args()

    if args.quick:
        args.frames = min(args.frames, 12)
        args.warmup = min(args.warmup, 3)
        args.repeats = 1
    suites = [item.strip() for item in args.suite.split(",") if item.strip()]
    valid = {"headless", "game", "editor", "scheduling", "allocation"}
    unknown = [item for item in suites if item not in valid]
    if unknown:
        parser.error(f"unknown suite(s): {', '.join(unknown)}")
    if args.skip_allocation and "allocation" in suites:
        suites.remove("allocation")
    if any(item in suites for item in ("game", "editor", "allocation")) and args.frames < 10:
        args.frames = 12

    binaries = {
        "launcher": args.launcher.resolve(),
        "engine": args.engine.resolve(),
        "window_c": args.window.resolve(),
    }
    out = args.out.resolve()
    if out.exists():
        shutil.rmtree(out)
    ensure_dirs(out)

    need_render = any(item in suites for item in ("game", "editor", "allocation"))
    modules = build_normal(binaries, out, need_render)
    binaries["engine"] = ROOT / "target" / "debug" / ("engine" + EXE)
    binaries["engine_alloc"] = out / "alloc_modules" / ("engine_alloc" + EXE)

    fixtures = {
        "light": write_project(out / "fixtures" / "light", "light", 8, True),
        "heavy": write_project(out / "fixtures" / "heavy", "heavy", 96, True),
    }
    replays = {}
    for scene in ("light", "heavy"):
        for tick_load, dt_ns in ((0, 0), (1, TICK_NS), (2, 2 * TICK_NS)):
            path = out / "replays" / f"{scene}-tick{tick_load}.ron"
            write_frame_replay(path, fixtures[scene] / "project.ron", dt_ns,
                               args.warmup + args.frames)
            replays[f"{scene}-tick{tick_load}"] = path

    report = {
        "format_version": BENCHMARK_REPORT_VERSION,
        "metadata": {
            "engine_git": git_info(ROOT),
            "core_git": git_info(CORE),
            "os": platform.platform(),
            "architecture": platform.machine(),
            "python": platform.python_version(),
            "compilers": {
                "rustc": command_output(["rustc", "--version"]),
                "cargo": command_output(["cargo", "--version"]),
                "clang": command_output(["clang", "--version"]),
            },
            "gpu": gpu_info(),
            "profile": "debug",
            "provider": "rust",
            "features": {"tracy": False, "alloc_metrics": "per-suite"},
            "launcher": str(args.launcher.resolve()),
            "engine": str(binaries["engine"]),
            "warmup_frames": args.warmup,
            "measured_frames": args.frames,
            "repeats": args.repeats,
            "quick": args.quick,
            "metric_definitions": {
                "clock": "std::time::Instant (monotonic)",
                "frame_ms": "host frame begin to host frame end",
                "wait_ms": "previous frame end to current frame begin (idle/scheduling)",
                "cpu_ms": "sum of explicitly measured CPU phases; excludes wait_ms, prep_ms, render_wait_ms and render_service_ms",
                "gpu_ms": "Vulkan timestamp query result when valid",
                "render_wait_ms": "explicit GPU fence wait inside renderer",
                "prep_wait_ms": "time inside launcher.jobs run_chunks for draw packet prep",
                "lifecycle": "stdout runtime lifecycle marker arrival from process spawn",
            },
            "closure": closure_info(
                binaries,
                modules,
                ["runtime", "physics", "asset"]
                + (["render", "editor", "winit", "window"] if need_render else []),
                "launcher",
            ),
        },
        "cases": [],
        "scheduling": {},
        "allocation": [],
        "limitations": [
            "Stage 0 metrics are opt-in and use monotonic wall time; no hardware performance "
            "counters or per-core CPU time are collected.",
            "Old Editor and launcher ModelPanels are not treated as the same functional scene "
            "before stage 2; editor numbers are decomposition diagnostics only.",
            "Input-to-frame latency and idle wakeups are explicitly unavailable in this harness; "
            "see scheduling fields for reasons.",
        ],
    }

    if "headless" in suites:
        report["cases"] += run_headless_cases(
            out, binaries, modules, fixtures, replays,
            quick=args.quick, warmup=args.warmup, frames=args.frames, repeats=args.repeats,
        )
    if "game" in suites:
        report["cases"] += run_game_cases(
            out, binaries, modules, fixtures,
            quick=args.quick, warmup=args.warmup, frames=args.frames, repeats=args.repeats,
        )
    if "editor" in suites:
        report["cases"] += run_editor_cases(
            out, binaries, modules, fixtures,
            quick=args.quick, warmup=args.warmup, frames=args.frames, repeats=args.repeats,
        )
    if "scheduling" in suites:
        report["scheduling"] = run_scheduling_idle(
            out, binaries, modules, fixtures, repeats=1 if args.quick else args.repeats
        )
    if "allocation" in suites:
        alloc_modules = build_alloc_modules(binaries, out)
        report["metadata"]["closure_alloc"] = closure_info(
            binaries, alloc_modules,
            ["runtime", "physics", "asset", "render", "editor", "winit", "window"], "launcher",
        )
        report["allocation"] = run_allocation_cases(
            out, alloc_modules, fixtures, replays, binaries,
            warmup=min(args.warmup, 2), repeats=1 if args.quick else args.repeats,
        )

    projects = {
        scene: {
            "content_revision": content_revision(root),
            "sha256": project_artifact_hash(root),
        }
        for scene, root in fixtures.items()
    }
    report["metadata"]["projects"] = projects
    report["metadata"]["link_modes"] = ["dynamic", "single_process"]
    for case in report["cases"]:
        project_info = projects.get(case["scene"], {})
        case["project_content_revision"] = project_info.get("content_revision")
        case["project_artifact_sha256"] = project_info.get("sha256")
        launch = case.get("launch", {})
        if "replay" in launch:
            case["replay_id"] = Path(launch["replay"]).stem
        else:
            case["replay_id"] = f"fixed-dt-{launch.get('dt_ns')}-warmup-{case['warmup']}"
        if case["path"] == "old":
            engine_path = Path(report["metadata"]["engine"])
            case["artifact_sha256"] = file_sha256(engine_path)
            case["artifact_closure_bytes"] = engine_path.stat().st_size
        else:
            case["artifact_sha256"] = report["metadata"]["closure"].get("sha256")
            case["artifact_closure_bytes"] = report["metadata"]["closure"].get("closure_bytes")
        case["features"] = {"tracy": False, "alloc_metrics": False}
        for repeat in case["repeats"]:
            internal = repeat.get("internal") or {}
            frames = internal.get("measured_frames", 0)
            summary = internal.get("summary", {})
            frame_p50 = summary.get("frame_ms", {}).get("p50") if summary else None
            wall_ms = repeat.get("wall_ms")
            repeat["throughput"] = {
                "measured_frames": frames,
                "process_wall_ms": wall_ms,
                "frames_per_second_process_wall": (
                    frames / (wall_ms / 1000.0) if frames and wall_ms else None
                ),
                "frames_per_second_frame_work_p50": (
                    1000.0 / frame_p50 if frame_p50 else None
                ),
                "frame_ms_p50": frame_p50,
                "wait_ms_p50": summary.get("wait_ms", {}).get("p50") if summary else None,
            }

    report_path = out / "report.json"
    write(report_path, json.dumps(report, indent=2))
    print(f"benchmark report: {report_path}", flush=True)
    print(f"cases: {len(report['cases'])}, allocation suites: {len(report['allocation'])}", flush=True)
    print(json.dumps({
        "format_version": BENCHMARK_REPORT_VERSION,
        "out": str(out),
        "cases": len(report["cases"]),
    }))


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        if error.stderr:
            print(error.stderr, file=sys.stderr)
        raise SystemExit(error.returncode)
