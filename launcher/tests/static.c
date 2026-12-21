#include <string.h>

#include "host.h"

PluginDesc* launcher_test_independent_desc(void);
PluginDesc* launcher_test_stateful_desc(void);
PluginDesc* launcher_test_platform_desc(void);
PluginDesc* launcher_test_failing_desc(void);
const PluginDesc* launcher_test_rust_desc(void);

const PluginDesc* launcher_static_desc(const char* name) {
    if (strcmp(name, "independent") == 0) return launcher_test_independent_desc();
    if (strcmp(name, "stateful") == 0) return launcher_test_stateful_desc();
    if (strcmp(name, "test-platform") == 0) return launcher_test_platform_desc();
    if (strcmp(name, "failing") == 0) return launcher_test_failing_desc();
    if (strcmp(name, "mixed-entry") == 0) return launcher_test_rust_desc();
    return NULL;
}

ModuleBindFn launcher_static_bind(const char* name) {
    (void)name;
    return NULL;
}
