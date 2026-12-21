#include "host.h"

#include <stdio.h>
#include <string.h>

#include "plugin/seh.h"

#ifndef HOST_PLUGINS_STATIC
typedef struct DescCall {
    const PluginDesc* (*get_desc)(void);
    const PluginDesc* desc;
} DescCall;

static b32 call_desc(void* user) {
    DescCall* call = user;
    call->desc = call->get_desc();
    return call->desc != NULL;
}

static b32 path_separator(char ch) {
#ifdef _WIN32
    return ch == '/' || ch == '\\';
#else
    return ch == '/';
#endif
}

static Module* open_image(Str manifest_path, Str image) {
    b32 absolute = path_separator(image.ptr[0]);
#ifdef _WIN32
    if (image.len >= 2 && image.ptr[1] == ':') {
        if (image.len < 3 || !path_separator(image.ptr[2])) return NULL;
        absolute = 1;
    }
#endif
    if (absolute) return platform_dll_load(image);
    usize prefix = manifest_path.len;
    while (prefix && !path_separator(manifest_path.ptr[prefix - 1])) --prefix;
    char path[4094];
    if (prefix >= sizeof path || image.len >= sizeof path - prefix) return NULL;
    memcpy(path, manifest_path.ptr, prefix);
    memcpy(path + prefix, image.ptr, image.len);
    return platform_dll_load((Str){path, prefix + image.len});
}
#endif

static b32 load_one(Host* host, u32 index, Str manifest_path) {
    const ModuleSpec* spec = &host->manifest.modules[index];
    LoadedModule* module = &host->modules[index];
#ifdef HOST_PLUGINS_STATIC
    (void)manifest_path;
    module->desc = launcher_static_desc(spec->name);
    module->bind = launcher_static_bind(spec->name);
#else
    module->image = open_image(manifest_path, spec->path);
    char symbol_name[PLUGIN_NAME_MAX + 24];
    snprintf(symbol_name, sizeof symbol_name, "plugin_get_desc_%s", spec->name);
    void* symbol = platform_dll_symbol(module->image, symbol_name);
    if (!symbol) {
        /* Known providers keep their unmangled names unique in the rlib graph; a renamed module
           manifest still finds the descriptor here. */
        static const char* const known[] = {
            "plugin_get_desc_asset", "plugin_get_desc_runtime", "plugin_get_desc_physics",
            "plugin_get_desc_render", "plugin_get_desc_editor", "plugin_get_desc_winit",
            "plugin_get_desc_window",
        };
        for (usize i = 0; !symbol && i < ARRAY_COUNT(known); ++i) {
            symbol = platform_dll_symbol(module->image, known[i]);
        }
    }
    if (!symbol) symbol = platform_dll_symbol(module->image, "plugin_get_desc");
    if (symbol) {
        DescCall call = {0};
        STATIC_ASSERT(sizeof call.get_desc == sizeof symbol, "descriptor pointer ABI");
        memcpy(&call.get_desc, &symbol, sizeof symbol);
        if (seh_call(call_desc, &call) > 0) module->desc = call.desc;
    }
    snprintf(symbol_name, sizeof symbol_name, "plugin_launcher_bind_%s", spec->name);
    void* bind_symbol = platform_dll_symbol(module->image, symbol_name);
    if (!bind_symbol) bind_symbol = platform_dll_symbol(module->image, "plugin_launcher_bind");
    if (bind_symbol) {
        STATIC_ASSERT(sizeof module->bind == sizeof bind_symbol, "bind pointer ABI");
        memcpy(&module->bind, &bind_symbol, sizeof bind_symbol);
    }
#endif
    /* The launcher owns the image so it can inspect the same descriptor that the core validates. */
    if (!module->desc) {
        fprintf(stderr, "launcher: cannot load descriptor for %s (%.*s)\n",
                spec->name, (int)spec->path.len, spec->path.ptr);
        return 0;
    }
    Plugin* plugin = plugin_add_static(host->registry, module->desc);
    if (!plugin) return 0;
    if (strcmp(plugin_name(plugin), spec->name) != 0) {
        fprintf(stderr, "launcher: module %s declares name %s\n", spec->name, plugin_name(plugin));
        return 0;
    }
    module->scope = (Scope){.host = host, .plugin = plugin};
    return 1;
}

static u32 module_index(const Host* host, const char* name) {
    for (u32 i = 0; i < host->manifest.module_count; ++i) {
        if (strcmp(host->manifest.modules[i].name, name) == 0) return i;
    }
    return host->manifest.module_count;
}

static b32 validate_graph(Host* host) {
    const u32 count = host->manifest.module_count;
    u32 dependencies[PLUGIN_MAX_PLUGINS] = {0};
    STATIC_ASSERT(PLUGIN_MAX_PLUGINS <= 32, "dependency bitset width");
    for (u32 i = 0; i < count; ++i) {
        const PluginDesc* desc = host->modules[i].desc;
        for (u32 j = 0; j < PLUGIN_MAX_DEPS && desc->deps[j]; ++j) {
            u32 dependency = module_index(host, desc->deps[j]);
            if (dependency == count) {
                fprintf(stderr, "launcher: %s requires missing module %s\n", desc->name, desc->deps[j]);
                return 0;
            }
            dependencies[i] |= UINT32_C(1) << dependency;
        }
    }
    u32 placed = 0;
    while (host->order_count < count) {
        u32 before = placed;
        for (u32 i = 0; i < count; ++i) {
            u32 bit = UINT32_C(1) << i;
            if ((placed & bit) || (dependencies[i] & ~placed)) continue;
            host->order[host->order_count++] = i;
            placed |= bit;
        }
        if (placed == before) {
            fprintf(stderr, "launcher: plugin dependency cycle blocks");
            for (u32 i = 0; i < count; ++i) {
                if (!(placed & (UINT32_C(1) << i))) fprintf(stderr, " %s", host->modules[i].desc->name);
            }
            fputc('\n', stderr);
            return 0;
        }
    }
    return 1;
}

static b32 select_role(const Host* host, const char* role, const char* service, LauncherBinding* out) {
    for (u32 i = 0; i < host->manifest.role_count; ++i) {
        const RoleSpec* spec = &host->manifest.roles[i];
        if (strcmp(role, spec->role) != 0) continue;
        if (strcmp(service, spec->service) != 0 || spec->version != LAUNCHER_ABI_VERSION) break;
        *out = i + 1;
        return 1;
    }
    fprintf(stderr, "launcher: role %s must require %s/v%u\n", role, service, LAUNCHER_ABI_VERSION);
    return 0;
}

b32 modules_load(Host* host, Str manifest_path) {
    for (u32 i = 0; i < host->manifest.module_count; ++i) {
        if (!load_one(host, i, manifest_path)) return 0;
    }
    if (!validate_graph(host)) return 0;
    if (!select_role(host, host->manifest.entry, LAUNCHER_ENTRY, &host->entry)) return 0;
    if (strcmp(host->manifest.platform, "headless") != 0 &&
        !select_role(host, host->manifest.platform, LAUNCHER_PLATFORM, &host->platform)) return 0;

    Services* services = plugin_registry_services(host->registry);
    if (!services_register(services, LAUNCHER_JOBS, LAUNCHER_ABI_VERSION, (void*)&launcher_jobs, UINT64_MAX)) {
        return 0;
    }
    for (u32 i = 0; i < host->manifest.role_count; ++i) {
        const RoleSpec* spec = &host->manifest.roles[i];
        u32 provider = module_index(host, spec->provider);
        if (provider == host->manifest.module_count) {
            fprintf(stderr, "launcher: missing provider %s for role %s\n", spec->provider, spec->role);
            return 0;
        }
        host->roles[i].provider = &host->modules[provider].scope;
        if (!services_ref(services, spec->service, spec->version, &host->roles[i].ref)) return 0;
    }
    return 1;
}

static b32 published_by(const Host* host, const RoleSpec* spec, const Role* role) {
    ServiceBindingSnapshot published[PLUGIN_MAX_SERVICES];
    u32 count = 0;
    if (!services_snapshot_owner(plugin_registry_services(host->registry), role->provider->owner,
                                 published, ARRAY_COUNT(published), &count)) return 0;
    for (u32 i = 0; i < count; ++i) {
        const ServiceBindingSnapshot* service = &published[i];
        if (service->has_vtable && service->vtable == *role->ref.slot &&
            service->version == spec->version && strcmp(service->name, spec->service) == 0) return 1;
    }
    return 0;
}

b32 modules_publish(Host* host) {
    if (!plugin_start_all(host->registry)) return 0;
    for (u32 i = 0; i < host->manifest.module_count; ++i) {
        Scope* scope = &host->modules[i].scope;
        scope->owner = plugin_api(scope->plugin)->owner;
    }
    for (u32 i = 0; i < host->manifest.role_count; ++i) {
        const RoleSpec* spec = &host->manifest.roles[i];
        const Role* role = &host->roles[i];
        const LauncherAbi* abi = *role->ref.slot;
        if (!abi || !published_by(host, spec, role) || abi->version != spec->version ||
            abi->struct_size < sizeof *abi) {
            fprintf(stderr, "launcher: %s must publish %s/v%u for role %s\n",
                    spec->provider, spec->service, spec->version, spec->role);
            return 0;
        }
        if (i + 1 == host->entry) {
            const LauncherEntry* entry = *role->ref.slot;
            if (abi->struct_size != sizeof *entry || !entry->start || !entry->frame || !entry->stop) {
                fprintf(stderr, "launcher: incomplete entry service\n");
                return 0;
            }
        }
        if (i + 1 == host->platform) {
            const LauncherPlatform* platform = *role->ref.slot;
            if (abi->struct_size != sizeof *platform || !platform->open || !platform->run ||
                !platform->command || !platform->close) {
                fprintf(stderr, "launcher: incomplete platform service\n");
                return 0;
            }
        }
    }
    /* Providers that want the jobs/resolver bindings receive their own scope once the manifest
       graph is valid; the entry service gets the same context in start(). */
    for (u32 i = 0; i < host->manifest.module_count; ++i) {
        LoadedModule* module = &host->modules[i];
        if (!module->bind) continue;
        const LauncherContext context = {
            .struct_size = sizeof context,
            .args = {host->manifest.args.ptr, host->manifest.args.len},
            .initial_window = NULL,
            .services = &launcher_resolver,
            .scope = &module->scope,
        };
        LauncherStatus status = module->bind(plugin_state(module->scope.plugin), &context);
        if (status != LAUNCHER_OK) {
            fprintf(stderr, "launcher: %s launcher bind failed (status %d)\n",
                    plugin_name(module->scope.plugin), status);
            return 0;
        }
    }
    return 1;
}

void modules_unload(Host* host) {
    if (host->registry) plugin_unload_all(host->registry);
    for (u32 i = 0; i < host->manifest.module_count; ++i) {
        platform_dll_unload(host->modules[i].image);
        host->modules[i].image = NULL;
    }
}

LauncherStatus host_resolve(const Host* host, LauncherBinding binding, LauncherService* out) {
    if (!binding || binding > host->manifest.role_count || !out) return LAUNCHER_INVALID;
    const Role* role = &host->roles[binding - 1];
    const void* ops = *role->ref.slot;
    if (!ops) return LAUNCHER_UNAVAILABLE;
    *out = (LauncherService){ops, plugin_state(role->provider->plugin), role->provider};
    return LAUNCHER_OK;
}

static LauncherStatus find(void* state, LauncherString role, LauncherBinding* out) {
    const Scope* scope = state;
    if (!scope_on_engine(scope) || !role.data || !out || !role.len || role.len >= PLUGIN_NAME_MAX) {
        return LAUNCHER_INVALID;
    }
    if (role.len == sizeof LAUNCHER_JOBS - 1 && memcmp(role.data, LAUNCHER_JOBS, role.len) == 0) {
        *out = JOBS_BINDING;
        return LAUNCHER_OK;
    }
    for (u32 i = 0; i < scope->host->manifest.role_count; ++i) {
        const char* name = scope->host->manifest.roles[i].role;
        if (strlen(name) == role.len && memcmp(role.data, name, role.len) == 0) {
            *out = i + 1;
            return LAUNCHER_OK;
        }
    }
    return LAUNCHER_UNAVAILABLE;
}

static LauncherStatus resolve(void* state, LauncherBinding binding, LauncherService* out) {
    Scope* scope = state;
    if (!scope_on_engine(scope) || !out) return LAUNCHER_INVALID;
    if (binding == JOBS_BINDING) {
        *out = (LauncherService){&launcher_jobs, scope, scope};
        return LAUNCHER_OK;
    }
    return host_resolve(scope->host, binding, out);
}

const LauncherResolver launcher_resolver = {
    .abi = {sizeof(LauncherResolver), LAUNCHER_ABI_VERSION}, .find = find, .resolve = resolve,
};
