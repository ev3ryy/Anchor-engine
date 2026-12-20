from pathlib import Path
import subprocess
import sys


def check(exe, name, manifest, expected, *, output=(), errors=(), absent=()):
    path = exe.parent / f"{name}.manifest"
    path.write_bytes(manifest if isinstance(manifest, bytes) else manifest.encode("utf-8"))
    result = subprocess.run([exe, path], cwd=exe.parent.parent, capture_output=True, text=True, timeout=15)
    details = f"{name}: exit {result.returncode}\n{result.stdout}{result.stderr}"
    assert result.returncode == expected, details
    start = 0
    for marker in output:
        index = result.stdout.find(marker, start)
        assert index >= 0, details
        start = index + len(marker)
    for marker in errors:
        assert marker in result.stderr, details
    for marker in absent:
        assert marker not in result.stdout + result.stderr, details
    assert "allocation balance" not in result.stderr, details


def main(exe, suffix, mode):
    independent = f"""launcher 1
module independent independent{suffix}
require session launcher.entry 1 independent
entry session
platform headless
"""
    mixed = f"""launcher 1
module mixed-entry mixed-entry{suffix}
module stateful stateful{suffix}
module test-platform test-platform{suffix}
require session launcher.entry 1 mixed-entry
require counter test.counter 1 stateful
require window launcher.platform 1 test-platform
entry session
platform window
background 1
"""
    completed = ("stateful: init", "mixed: start", "mixed: CPU group finished with background job held",
                 "mixed: stop collected 64 cancellations", "platform: close", "mixed: shutdown",
                 "platform: shutdown", "stateful: legacy jobs drained", "stateful: shutdown")
    check(exe, "independent", independent, 0, output=("independent: stop",))
    check(exe, "exit-code", independent + "args exit7\n", 7, output=("independent: stop",))
    check(exe, "mixed", mixed, 0, output=completed)
    check(exe, "frame-failure", mixed + "args fail-frame\n", 1, output=completed, errors=("entry frame failed",))
    check(exe, "start-failure", mixed + "args fail-start\n", 1,
          output=("stateful: init", "mixed: cleaned partial start", "platform: close", "mixed: shutdown",
                  "platform: shutdown", "stateful: shutdown"), errors=("entry start failed",),
          absent=("stop collected",))
    check(exe, "init-rollback", mixed.replace("launcher 1\n", f"launcher 1\nmodule failing failing{suffix}\n"), 1,
          output=("failing: cleaned partial init", "stateful: init", "mixed: shutdown", "stateful: shutdown"),
          errors=("plugin startup failed",), absent=("mixed: start", "failing: shutdown"))
    check(exe, "missing-dependency", mixed.replace(f"module stateful stateful{suffix}\n", ""), 1,
          errors=("requires missing module stateful",), absent=("stateful: init", "platform: shutdown"))
    check(exe, "wrong-version", mixed.replace("test.counter 1", "test.counter 2"), 1,
          output=("mixed: shutdown", "stateful: shutdown"), errors=("must publish test.counter/v2",),
          absent=("mixed: start", "platform: close"))
    check(exe, "wrong-provider", mixed.replace("test.counter 1 stateful", "test.counter 1 mixed-entry"), 1,
          output=("mixed: shutdown", "stateful: shutdown"), errors=("mixed-entry must publish test.counter/v1",),
          absent=("mixed: start",))
    check(exe, "wrong-entry", mixed.replace("launcher.entry 1", "launcher.entry 2"), 1,
          errors=("role session must require launcher.entry/v1",), absent=("stateful: init",))
    check(exe, "duplicate-role", mixed + "require counter test.duplicate 1 stateful\n", 1,
          errors=("duplicate role",), absent=("stateful: init",))
    check(exe, "invalid-utf8", mixed.encode() + b"args \xed\xa0\x80\n", 1,
          errors=("expected UTF-8",), absent=("stateful: init",))
    if mode == "dynamic":
        check(exe, "dependency-cycle", mixed.replace(f"stateful{suffix}", f"cyclic{suffix}"), 1,
              errors=("dependency cycle",), absent=("stateful: init",))
        check(exe, "missing-dll", mixed.replace(f"stateful{suffix}", f"missing{suffix}"), 1,
              errors=("cannot load descriptor for stateful",), absent=("stateful: init",))
    print(f"{mode}: launcher acceptance tests passed", flush=True)


if __name__ == "__main__":
    main(Path(sys.argv[1]), sys.argv[2], sys.argv[3])
