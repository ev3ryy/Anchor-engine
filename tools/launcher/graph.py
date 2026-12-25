"""Single registration graph shared by launcher builds, release archives and tests.

A profile selects the plugin modules linked into the static release launcher and the
roles those modules must publish. Dev manifests are written from the same tables so a
missing descriptor or bind hook fails both paths identically.
"""

from dataclasses import dataclass


@dataclass(frozen=True)
class Module:
    name: str
    kind: str  # "rust", "c", or "c++"
    descriptor: str
    bind: str | None = None
    source: str | None = None  # relative to the engine root for C plugins
    archive: str | None = None


@dataclass(frozen=True)
class Role:
    role: str
    service: str
    version: int
    provider: str


@dataclass(frozen=True)
class Profile:
    name: str
    modules: tuple[Module, ...]
    roles: tuple[Role, ...]
    platform: str
    background: int | None
    features: tuple[str, ...]
    crates: tuple[str, ...]


MODULES = {
    "runtime": Module("runtime", "rust", "plugin_get_desc_runtime"),
    "physics": Module("physics", "rust", "plugin_get_desc_physics"),
    "physics_cpp": Module(
        "physics_cpp",
        "c++",
        "plugin_get_desc_physics_cpp",
        source="launcher/plugins/physics/physics_cpp.cpp",
        archive="physics_cpp",
    ),
    "asset": Module(
        "asset",
        "rust",
        "plugin_get_desc_asset",
        bind="plugin_launcher_bind_asset",
    ),
    "render": Module(
        "render",
        "rust",
        "plugin_get_desc_render",
        bind="plugin_launcher_bind_render",
    ),
    "editor": Module(
        "editor",
        "rust",
        "plugin_get_desc_editor",
        bind="plugin_launcher_bind_editor",
    ),
    "window": Module(
        "window",
        "c",
        "plugin_get_desc_window",
        source="launcher/plugins/window/window.c",
        archive="window_plugin",
    ),
    "winit": Module("winit", "rust", "plugin_get_desc_winit"),
}

SESSION = Role("session", "launcher.entry", 1, "runtime")
SCENE = Role("scene", "anchor.scene", 1, "runtime")
PHYSICS = Role("physics", "anchor.physics", 1, "physics")
PHYSICS_CPP = Role("physics", "anchor.physics", 1, "physics_cpp")
ASSET = Role("asset", "anchor.asset", 1, "asset")
RENDER = Role("render", "anchor.render", 1, "render")
EDITOR = Role("editor", "anchor.editor", 1, "editor")
WINDOW_C = Role("window", "launcher.platform", 1, "window")
WINDOW_WINIT = Role("window", "launcher.platform", 1, "winit")


def _profile(name, module_names, roles, platform, background, features, crates):
    return Profile(
        name=name,
        modules=tuple(MODULES[module] for module in module_names),
        roles=tuple(roles),
        platform=platform,
        background=background,
        features=tuple(features),
        crates=tuple(crates),
    )


def _with_cpp_physics(name, base):
    modules = tuple(
        MODULES["physics_cpp"] if module.name == "physics" else module
        for module in base.modules
    )
    roles = tuple(
        PHYSICS_CPP if role.role == "physics" else role for role in base.roles
    )
    features = tuple(feature + "-cpp" for feature in base.features)
    return Profile(
        name=name,
        modules=modules,
        roles=roles,
        platform=base.platform,
        background=base.background,
        features=features,
        crates=base.crates,
    )


_RUST_PROFILES = {
    "headless": _profile(
        "headless",
        ("runtime", "physics", "asset"),
        (SESSION, SCENE, PHYSICS, ASSET),
        "headless",
        None,
        ("headless",),
        ("runtime", "physics", "asset"),
    ),
    "game": _profile(
        "game",
        ("runtime", "physics", "asset", "render", "window"),
        (SESSION, SCENE, PHYSICS, ASSET, RENDER, WINDOW_C),
        "window",
        1,
        ("game",),
        ("runtime", "physics", "asset", "render"),
    ),
    "editor": _profile(
        "editor",
        ("runtime", "physics", "asset", "render", "editor", "winit"),
        (SESSION, SCENE, PHYSICS, ASSET, RENDER, EDITOR, WINDOW_WINIT),
        "window",
        1,
        ("editor",),
        ("runtime", "physics", "asset", "render", "editor", "window"),
    ),
}
PROFILES = {
    name: _with_cpp_physics(name, profile)
    for name, profile in _RUST_PROFILES.items()
}
for name, profile in _RUST_PROFILES.items():
    PROFILES[name + "-rust"] = profile


def manifest_text(profile: Profile, args: str, module_suffix: str = "", *,
                  module_names=None, role_names=None, platform=None) -> str:
    modules = [m for m in profile.modules if module_names is None or m.name in module_names]
    roles = [r for r in profile.roles if role_names is None or r.role in role_names]
    lines = ["launcher 1"]
    for module in modules:
        lines.append(f"module {module.name} {module.name}{module_suffix}")
    for role in roles:
        lines.append(f"require {role.role} {role.service} {role.version} {role.provider}")
    lines.append(f"entry {roles[0].role}")
    lines.append(f"platform {platform or profile.platform}")
    if profile.background is not None:
        lines.append(f"background {profile.background}")
    if args:
        lines.append(f"args {args}")
    return "\n".join(lines) + "\n"


def static_registry_source(profile: Profile) -> str:
    modules = profile.modules
    lines = [
        "/* Generated from tools/launcher/graph.py for the selected release profile. */",
        '#include <string.h>',
        '#include "host.h"',
        "",
    ]
    for module in modules:
        lines.append(f"const PluginDesc* {module.descriptor}(void);")
        if module.bind:
            lines.append(
                f"LauncherStatus {module.bind}(void* state, const LauncherContext* context);"
            )
    lines.append("")
    lines.append("const PluginDesc* launcher_static_desc(const char* name) {")
    for module in modules:
        lines.append(
            f'    if (strcmp(name, "{module.name}") == 0) return {module.descriptor}();'
        )
    lines.append("    return NULL;")
    lines.append("}")
    lines.append("")
    lines.append("ModuleBindFn launcher_static_bind(const char* name) {")
    lines.append("    (void)name;")
    binds = [module for module in modules if module.bind]
    if binds:
        for module in binds:
            lines.append(
                f'    if (strcmp(name, "{module.name}") == 0) return {module.bind};'
            )
    lines.append("    return NULL;")
    lines.append("}")
    return "\n".join(lines) + "\n"
