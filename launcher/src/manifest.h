#ifndef LAUNCHER_MANIFEST_H
#define LAUNCHER_MANIFEST_H

#include "plugin/plugin.h"

typedef struct ModuleSpec {
    char name[PLUGIN_NAME_MAX];
    Str path;
} ModuleSpec;

typedef struct RoleSpec {
    char role[PLUGIN_NAME_MAX];
    char service[PLUGIN_NAME_MAX];
    char provider[PLUGIN_NAME_MAX];
    u32 version;
} RoleSpec;

typedef struct Manifest {
    ModuleSpec modules[PLUGIN_MAX_PLUGINS];
    RoleSpec roles[PLUGIN_MAX_SERVICES - 1];
    char entry[PLUGIN_NAME_MAX];
    char platform[PLUGIN_NAME_MAX];
    Str args;
    u32 module_count;
    u32 role_count;
    u32 background_workers;
} Manifest;

b32 manifest_parse(Str path, Span data, Manifest* out);

#endif
