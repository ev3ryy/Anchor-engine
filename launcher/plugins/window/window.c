/* C11 Win32 platform backend for launcher.platform/v1.
   The process main thread owns the window and pumps messages; callbacks run on a dedicated engine
   thread. Window commands cross from the engine thread through a small locked queue applied by the
   pump; input crosses the other way through the frame input packet. */

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "launcher.h"
#include "plugin/plugin.h"

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <windowsx.h>
#endif

typedef struct PluginState {
    EngineAPI* api;
    void* context;
} PluginState;

#ifdef _WIN32

#define WINDOW_INPUT_CAPACITY 1024
#define WINDOW_COMMAND_CAPACITY 16
#define WINDOW_TITLE_MAX 128
#define WINDOW_WM_APPLY_COMMANDS (WM_APP + 1)

typedef struct PendingCommand {
    u32 kind;
    u32 a;
    u32 b;
    u32 title_len;
    char title[WINDOW_TITLE_MAX + 1];
} PendingCommand;

typedef struct WindowContext {
    LauncherPlatformRun callbacks;
    CRITICAL_SECTION lock;
    HANDLE frame_event;
    HANDLE done_event;
    HANDLE engine_thread;
    DWORD engine_tid;
    HWND hwnd;
    HINSTANCE instance;
    b32 alive;
    b32 focused;
    b32 minimized;
    b32 closed;
    b32 fullscreen;
    b32 cursor_visible;
    b32 cursor_locked;
    RECT saved_rect;
    LONG saved_style;
    LONG saved_exstyle;
    u32 width;
    u32 height;
    u32 dpi;
    u64 generation;
    LauncherInputEvent events[WINDOW_INPUT_CAPACITY];
    u32 event_count;
    u64 dropped;
    PendingCommand commands[WINDOW_COMMAND_CAPACITY];
    u32 command_count;
    LauncherStatus result;
    b32 began;
} WindowContext;

static void push_event(WindowContext* ctx, u32 kind, u32 device, u32 code, i32 a, i32 b) {
    EnterCriticalSection(&ctx->lock);
    if (ctx->event_count < WINDOW_INPUT_CAPACITY) {
        LauncherInputEvent* event = &ctx->events[ctx->event_count++];
        event->kind = kind;
        event->device = device;
        event->code = code;
        event->a = a;
        event->b = b;
    } else {
        ctx->dropped += 1;
    }
    LeaveCriticalSection(&ctx->lock);
    SetEvent(ctx->frame_event);
}

static void update_client_size(WindowContext* ctx, b32 minimized, u32 fallback_width,
                               u32 fallback_height) {
    u32 width = fallback_width;
    u32 height = fallback_height;
    if (!minimized && ctx->hwnd != NULL) {
        RECT rect;
        if (GetClientRect(ctx->hwnd, &rect)) {
            width = (u32)(rect.right - rect.left);
            height = (u32)(rect.bottom - rect.top);
        }
    }
    EnterCriticalSection(&ctx->lock);
    ctx->minimized = minimized;
    ctx->width = width;
    ctx->height = height;
    ctx->generation += 1;
    LeaveCriticalSection(&ctx->lock);
    SetEvent(ctx->frame_event);
}

static void apply_raw_input(WindowContext* ctx, HRAWINPUT handle) {
    _Alignas(8) u8 buffer[256];
    UINT size = (UINT)sizeof buffer;
    const UINT got = GetRawInputData(handle, RID_INPUT, buffer, &size, sizeof(RAWINPUTHEADER));
    if (got == (UINT)-1 || got > sizeof buffer) return;
    const RAWINPUT* raw = (const RAWINPUT*)buffer;
    if (raw->header.dwType == RIM_TYPEKEYBOARD) {
        const RAWKEYBOARD* key = &raw->data.keyboard;
        if (key->VKey == 0xFF) return;
        const u32 kind = (key->Flags & RI_KEY_BREAK) ? LAUNCHER_INPUT_KEY_UP : LAUNCHER_INPUT_KEY_DOWN;
        const u32 value = kind == LAUNCHER_INPUT_KEY_DOWN ? 1u : 0u;
        push_event(ctx, kind, 0, key->VKey, (i32)value, (key->Flags & RI_KEY_E0) ? 1 : 0);
    } else if (raw->header.dwType == RIM_TYPEMOUSE) {
        const RAWMOUSE* mouse = &raw->data.mouse;
        if (!(mouse->usFlags & MOUSE_MOVE_ABSOLUTE)
            && (mouse->lLastX != 0 || mouse->lLastY != 0)) {
            push_event(ctx, LAUNCHER_INPUT_MOUSE_MOVE, 0, 0, mouse->lLastX, mouse->lLastY);
        }
        static const struct {
            USHORT down;
            USHORT up;
            u32 code;
        } buttons[] = {
            { RI_MOUSE_LEFT_BUTTON_DOWN, RI_MOUSE_LEFT_BUTTON_UP, 0 },
            { RI_MOUSE_RIGHT_BUTTON_DOWN, RI_MOUSE_RIGHT_BUTTON_UP, 1 },
            { RI_MOUSE_MIDDLE_BUTTON_DOWN, RI_MOUSE_MIDDLE_BUTTON_UP, 2 },
            { RI_MOUSE_BUTTON_4_DOWN, RI_MOUSE_BUTTON_4_UP, 3 },
            { RI_MOUSE_BUTTON_5_DOWN, RI_MOUSE_BUTTON_5_UP, 4 },
        };
        for (usize i = 0; i < ARRAY_COUNT(buttons); ++i) {
            if (mouse->usButtonFlags & buttons[i].down) {
                push_event(ctx, LAUNCHER_INPUT_MOUSE_BUTTON_DOWN, 0, buttons[i].code, 1, 0);
            }
            if (mouse->usButtonFlags & buttons[i].up) {
                push_event(ctx, LAUNCHER_INPUT_MOUSE_BUTTON_UP, 0, buttons[i].code, 0, 0);
            }
        }
        if (mouse->usButtonFlags & RI_MOUSE_WHEEL) {
            push_event(ctx, LAUNCHER_INPUT_MOUSE_WHEEL, 0, 0,
                       (i32)(SHORT)mouse->usButtonData, 0);
        }
        if (mouse->usButtonFlags & RI_MOUSE_HWHEEL) {
            push_event(ctx, LAUNCHER_INPUT_MOUSE_WHEEL, 0, 1,
                       (i32)(SHORT)mouse->usButtonData, 0);
        }
    }
}

static void reclip_cursor(WindowContext* ctx);

static void apply_cursor(WindowContext* ctx, b32 visible, b32 locked) {
    if (visible != ctx->cursor_visible) {
        if (visible) {
            while (ShowCursor(TRUE) < 0) {
            }
        } else {
            while (ShowCursor(FALSE) >= 0) {
            }
        }
        ctx->cursor_visible = visible;
    }
    if (locked != ctx->cursor_locked) {
        ctx->cursor_locked = locked;
        if (!locked) {
            ClipCursor(NULL);
        }
    }
    reclip_cursor(ctx);
}

static void reclip_cursor(WindowContext* ctx) {
    if (!ctx->cursor_locked || ctx->hwnd == NULL) return;
    RECT rect;
    if (!GetClientRect(ctx->hwnd, &rect)) return;
    POINT tl = { rect.left, rect.top };
    POINT br = { rect.right, rect.bottom };
    ClientToScreen(ctx->hwnd, &tl);
    ClientToScreen(ctx->hwnd, &br);
    const RECT clip = { tl.x, tl.y, br.x, br.y };
    ClipCursor(&clip);
}

static void apply_fullscreen(WindowContext* ctx, b32 enabled) {
    if (enabled == ctx->fullscreen || ctx->hwnd == NULL) return;
    if (enabled) {
        GetWindowRect(ctx->hwnd, &ctx->saved_rect);
        ctx->saved_style = GetWindowLongW(ctx->hwnd, GWL_STYLE);
        ctx->saved_exstyle = GetWindowLongW(ctx->hwnd, GWL_EXSTYLE);
        MONITORINFO info;
        memset(&info, 0, sizeof info);
        info.cbSize = sizeof info;
        const HMONITOR monitor = MonitorFromWindow(ctx->hwnd, MONITOR_DEFAULTTONEAREST);
        if (!GetMonitorInfoW(monitor, &info)) return;
        SetWindowLongW(ctx->hwnd, GWL_STYLE, WS_POPUP | WS_VISIBLE);
        SetWindowPos(ctx->hwnd, HWND_TOP, info.rcMonitor.left, info.rcMonitor.top,
                     info.rcMonitor.right - info.rcMonitor.left,
                     info.rcMonitor.bottom - info.rcMonitor.top,
                     SWP_FRAMECHANGED | SWP_NOOWNERZORDER);
    } else {
        SetWindowLongW(ctx->hwnd, GWL_STYLE, ctx->saved_style);
        SetWindowLongW(ctx->hwnd, GWL_EXSTYLE, ctx->saved_exstyle);
        SetWindowPos(ctx->hwnd, NULL, ctx->saved_rect.left, ctx->saved_rect.top,
                     ctx->saved_rect.right - ctx->saved_rect.left,
                     ctx->saved_rect.bottom - ctx->saved_rect.top,
                     SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOOWNERZORDER);
    }
    ctx->fullscreen = enabled;
}

static void apply_pending_commands(WindowContext* ctx) {
    PendingCommand local[WINDOW_COMMAND_CAPACITY];
    u32 count = 0;
    EnterCriticalSection(&ctx->lock);
    count = ctx->command_count;
    if (count > WINDOW_COMMAND_CAPACITY) count = WINDOW_COMMAND_CAPACITY;
    if (count) {
        memcpy(local, ctx->commands, count * sizeof local[0]);
        ctx->command_count = 0;
    }
    LeaveCriticalSection(&ctx->lock);
    for (u32 i = 0; i < count; ++i) {
        const PendingCommand* command = &local[i];
        switch (command->kind) {
        case LAUNCHER_WINDOW_CLOSE:
            if (ctx->hwnd != NULL) PostMessageW(ctx->hwnd, WM_CLOSE, 0, 0);
            break;
        case LAUNCHER_WINDOW_TITLE: {
            if (ctx->hwnd == NULL) break;
            wchar_t wide[WINDOW_TITLE_MAX + 1];
            const int length = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, command->title,
                                                   (int)command->title_len, wide,
                                                   WINDOW_TITLE_MAX);
            if (length < 0 || (command->title_len > 0 && length == 0)) break;
            wide[length] = L'\0';
            SetWindowTextW(ctx->hwnd, wide);
            break;
        }
        case LAUNCHER_WINDOW_CURSOR:
            apply_cursor(ctx, command->a != 0, command->b != 0);
            break;
        case LAUNCHER_WINDOW_FULLSCREEN:
            apply_fullscreen(ctx, command->a != 0);
            break;
        default:
            break;
        }
    }
}

static LRESULT CALLBACK window_proc(HWND hwnd, UINT message, WPARAM wparam, LPARAM lparam) {
    WindowContext* ctx = (WindowContext*)GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if (ctx == NULL) return DefWindowProcW(hwnd, message, wparam, lparam);
    switch (message) {
    case WM_INPUT:
        apply_raw_input(ctx, (HRAWINPUT)lparam);
        return 0;
    case WINDOW_WM_APPLY_COMMANDS:
        apply_pending_commands(ctx);
        return 0;
    case WM_SIZE: {
        const b32 minimized = wparam == SIZE_MINIMIZED;
        update_client_size(ctx, minimized, LOWORD(lparam), HIWORD(lparam));
        reclip_cursor(ctx);
        return 0;
    }
    case WM_MOVE:
        reclip_cursor(ctx);
        return 0;
    case WM_DPICHANGED: {
        const u32 dpi = (u32)LOWORD(wparam);
        EnterCriticalSection(&ctx->lock);
        ctx->dpi = dpi ? dpi : 96;
        LeaveCriticalSection(&ctx->lock);
        const RECT* suggested = (const RECT*)lparam;
        if (suggested != NULL) {
            SetWindowPos(hwnd, NULL, suggested->left, suggested->top,
                         suggested->right - suggested->left, suggested->bottom - suggested->top,
                         SWP_NOZORDER | SWP_NOACTIVATE);
        }
        return 0;
    }
    case WM_SETFOCUS:
        EnterCriticalSection(&ctx->lock);
        ctx->focused = 1;
        LeaveCriticalSection(&ctx->lock);
        SetEvent(ctx->frame_event);
        return 0;
    case WM_KILLFOCUS:
        EnterCriticalSection(&ctx->lock);
        ctx->focused = 0;
        LeaveCriticalSection(&ctx->lock);
        apply_cursor(ctx, TRUE, FALSE);
        SetEvent(ctx->frame_event);
        return 0;
    case WM_CLOSE:
        EnterCriticalSection(&ctx->lock);
        ctx->closed = 1;
        ctx->generation += 1;
        LeaveCriticalSection(&ctx->lock);
        SetEvent(ctx->frame_event);
        DestroyWindow(hwnd);
        return 0;
    case WM_DESTROY:
        EnterCriticalSection(&ctx->lock);
        ctx->closed = 1;
        ctx->alive = 0;
        LeaveCriticalSection(&ctx->lock);
        SetEvent(ctx->frame_event);
        return 0;
    case WM_ERASEBKGND:
        return 1;
    case WM_PAINT: {
        PAINTSTRUCT paint;
        BeginPaint(hwnd, &paint);
        EndPaint(hwnd, &paint);
        return 0;
    }
    default:
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
}

static LauncherWindow snapshot_window(WindowContext* ctx) {
    LauncherWindow window;
    memset(&window, 0, sizeof window);
    EnterCriticalSection(&ctx->lock);
    window.struct_size = (u32)sizeof window;
    window.surface_kind = LAUNCHER_SURFACE_WIN32;
    window.width_px = ctx->width;
    window.height_px = ctx->height;
    window.dpi = ctx->dpi;
    window.flags = (ctx->focused ? LAUNCHER_WINDOW_FOCUSED : 0u)
                   | (ctx->minimized ? LAUNCHER_WINDOW_MINIMIZED : 0u)
                   | (ctx->closed ? LAUNCHER_WINDOW_CLOSED : 0u);
    window.generation = ctx->generation;
    window.window = (void*)ctx->hwnd;
    window.instance = (void*)ctx->instance;
    LeaveCriticalSection(&ctx->lock);
    return window;
}

static DWORD WINAPI engine_thread_main(void* user) {
    WindowContext* ctx = (WindowContext*)user;
    const LauncherPlatformRun* callbacks = &ctx->callbacks;
    LauncherWindow window = snapshot_window(ctx);
    LauncherStatus status = callbacks->begin(callbacks->user, &window);
    ctx->began = status == LAUNCHER_OK;
    if (status == LAUNCHER_OK) {
        for (;;) {
            LauncherInputEvent events[WINDOW_INPUT_CAPACITY];
            u32 event_count = 0;
            u64 dropped = 0;
            EnterCriticalSection(&ctx->lock);
            event_count = ctx->event_count;
            if (event_count > WINDOW_INPUT_CAPACITY) event_count = WINDOW_INPUT_CAPACITY;
            if (event_count) {
                memcpy(events, ctx->events, event_count * sizeof events[0]);
                ctx->event_count = 0;
            }
            dropped = ctx->dropped;
            ctx->dropped = 0;
            LeaveCriticalSection(&ctx->lock);
            window = snapshot_window(ctx);
            const LauncherInput input = {
                .struct_size = (u32)sizeof(LauncherInput),
                .count = event_count,
                .events = event_count ? events : NULL,
                .dropped = dropped,
                .text = { NULL, 0 },
            };
            LauncherFrameRequest request;
            memset(&request, 0, sizeof request);
            status = callbacks->on_frame(callbacks->user, &input, &window, &request);
            if (status != LAUNCHER_OK) break;
            if (request.action == LAUNCHER_FRAME_EXIT) break;
            u32 timeout_ms = 16;
            if (request.action == LAUNCHER_FRAME_WAIT) {
                const u64 now = callbacks->now_ns();
                if (request.wake_ns <= now) {
                    timeout_ms = 0;
                } else {
                    const u64 delta = request.wake_ns - now;
                    const u64 ms = (delta + 999999u) / 1000000u;
                    timeout_ms = ms > 1000u ? 1000u : (u32)ms;
                }
            }
            if (window.flags & LAUNCHER_WINDOW_CLOSED) break;
            WaitForSingleObject(ctx->frame_event, timeout_ms);
            if (window.flags & LAUNCHER_WINDOW_CLOSED) break;
        }
    }
    if (ctx->began) callbacks->end(callbacks->user);
    ctx->result = status;
    SetEvent(ctx->done_event);
    return 0;
}

static b32 ensure_class(HINSTANCE instance) {
    WNDCLASSEXW window_class;
    memset(&window_class, 0, sizeof window_class);
    window_class.cbSize = sizeof window_class;
    window_class.style = CS_HREDRAW | CS_VREDRAW;
    window_class.lpfnWndProc = window_proc;
    window_class.hInstance = instance;
    window_class.hCursor = LoadCursorW(NULL, MAKEINTRESOURCEW(32512));
    window_class.lpszClassName = L"AnchorLauncherWindow";
    if (RegisterClassExW(&window_class) != 0) return 1;
    return GetLastError() == ERROR_CLASS_ALREADY_EXISTS;
}

static b32 create_window(WindowContext* ctx, u32 width, u32 height) {
    ctx->instance = GetModuleHandleW(NULL);
    if (!ensure_class(ctx->instance)) return 0;
    HWND hwnd = CreateWindowExW(0, L"AnchorLauncherWindow", L"Anchor Engine", WS_OVERLAPPEDWINDOW,
                                CW_USEDEFAULT, CW_USEDEFAULT, (int)width, (int)height, NULL, NULL,
                                ctx->instance, NULL);
    if (hwnd == NULL) return 0;
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, (LONG_PTR)ctx);
    ctx->hwnd = hwnd;
    const UINT dpi = GetDpiForWindow(hwnd);
    RECT frame = { 0, 0, (LONG)width, (LONG)height };
    if (dpi != 0 && AdjustWindowRectExForDpi(&frame, WS_OVERLAPPEDWINDOW, FALSE, 0, dpi)) {
        SetWindowPos(hwnd, NULL, 0, 0, frame.right - frame.left, frame.bottom - frame.top,
                     SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
    RAWINPUTDEVICE devices[2];
    memset(devices, 0, sizeof devices);
    devices[0].usUsagePage = 0x01;
    devices[0].usUsage = 0x06;
    devices[0].dwFlags = RIDEV_NOLEGACY;
    devices[0].hwndTarget = hwnd;
    devices[1].usUsagePage = 0x01;
    devices[1].usUsage = 0x02;
    devices[1].dwFlags = RIDEV_NOLEGACY;
    devices[1].hwndTarget = hwnd;
    if (!RegisterRawInputDevices(devices, 2, sizeof devices[0])) {
        DestroyWindow(hwnd);
        ctx->hwnd = NULL;
        return 0;
    }
    RECT client;
    if (GetClientRect(hwnd, &client)) {
        ctx->width = (u32)(client.right - client.left);
        ctx->height = (u32)(client.bottom - client.top);
    } else {
        ctx->width = width;
        ctx->height = height;
    }
    ctx->dpi = dpi ? dpi : 96;
    ctx->focused = GetForegroundWindow() == hwnd;
    ctx->alive = 1;
    ctx->minimized = 0;
    ctx->closed = 0;
    ctx->fullscreen = 0;
    ctx->cursor_visible = 1;
    ctx->cursor_locked = 0;
    ctx->generation = 1;
    ShowWindow(hwnd, SW_SHOW);
    UpdateWindow(hwnd);
    return 1;
}

static LauncherStatus open_platform(void* opaque, LauncherString args) {
    (void)args;
    PluginState* state = (PluginState*)opaque;
    if (state == NULL || state->context != NULL) return LAUNCHER_INVALID;
    WindowContext* ctx = (WindowContext*)calloc(1, sizeof *ctx);
    if (ctx == NULL) return LAUNCHER_ERROR;
    InitializeCriticalSection(&ctx->lock);
    ctx->frame_event = CreateEventW(NULL, FALSE, FALSE, NULL);
    ctx->done_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (ctx->frame_event == NULL || ctx->done_event == NULL) {
        if (ctx->frame_event != NULL) CloseHandle(ctx->frame_event);
        if (ctx->done_event != NULL) CloseHandle(ctx->done_event);
        DeleteCriticalSection(&ctx->lock);
        free(ctx);
        return LAUNCHER_ERROR;
    }
    if (!create_window(ctx, 1280, 720)) {
        CloseHandle(ctx->frame_event);
        CloseHandle(ctx->done_event);
        DeleteCriticalSection(&ctx->lock);
        free(ctx);
        return LAUNCHER_ERROR;
    }
    state->context = ctx;
    return LAUNCHER_OK;
}

static void pump_messages(WindowContext* ctx) {
    apply_pending_commands(ctx);
    MSG message;
    while (PeekMessageW(&message, NULL, 0, 0, PM_REMOVE)) {
        if (message.message == WM_QUIT) {
            EnterCriticalSection(&ctx->lock);
            ctx->closed = 1;
            ctx->alive = 0;
            LeaveCriticalSection(&ctx->lock);
            SetEvent(ctx->frame_event);
            continue;
        }
        TranslateMessage(&message);
        DispatchMessageW(&message);
    }
}

static LauncherStatus run_platform(void* opaque, const LauncherPlatformRun* callbacks) {
    PluginState* state = (PluginState*)opaque;
    if (state == NULL || state->context == NULL || callbacks == NULL || callbacks->begin == NULL
        || callbacks->on_frame == NULL || callbacks->end == NULL || callbacks->now_ns == NULL) {
        return LAUNCHER_INVALID;
    }
    WindowContext* ctx = (WindowContext*)state->context;
    ctx->callbacks = *callbacks;
    ctx->result = LAUNCHER_OK;
    ResetEvent(ctx->done_event);
    ctx->engine_thread = CreateThread(NULL, 0, engine_thread_main, ctx, 0, &ctx->engine_tid);
    if (ctx->engine_thread == NULL) return LAUNCHER_ERROR;
    for (;;) {
        pump_messages(ctx);
        const DWORD wait = MsgWaitForMultipleObjectsEx(1, &ctx->done_event, 16, QS_ALLINPUT,
                                                       MWMO_INPUTAVAILABLE);
        if (wait == WAIT_OBJECT_0) break;
        if (wait == WAIT_FAILED) break;
    }
    if (!ctx->alive && ctx->hwnd != NULL) {
        pump_messages(ctx);
    }
    WaitForSingleObject(ctx->engine_thread, INFINITE);
    CloseHandle(ctx->engine_thread);
    ctx->engine_thread = NULL;
    return ctx->result;
}

static LauncherStatus command_platform(void* opaque, const LauncherWindowCommand* command) {
    PluginState* state = (PluginState*)opaque;
    if (state == NULL || state->context == NULL || command == NULL
        || command->struct_size < sizeof *command) {
        return LAUNCHER_INVALID;
    }
    WindowContext* ctx = (WindowContext*)state->context;
    if (!ctx->alive) return LAUNCHER_UNAVAILABLE;
    if (command->kind < LAUNCHER_WINDOW_CLOSE || command->kind > LAUNCHER_WINDOW_FULLSCREEN) {
        return LAUNCHER_INVALID;
    }
    if (command->kind == LAUNCHER_WINDOW_TITLE) {
        if (command->title.len > WINDOW_TITLE_MAX
            || (command->title.len != 0 && command->title.data == NULL)) {
            return LAUNCHER_INVALID;
        }
    }
    PendingCommand pending;
    memset(&pending, 0, sizeof pending);
    pending.kind = command->kind;
    pending.a = command->a;
    pending.b = command->b;
    if (command->kind == LAUNCHER_WINDOW_TITLE) {
        pending.title_len = (u32)command->title.len;
        if (pending.title_len) memcpy(pending.title, command->title.data, pending.title_len);
        pending.title[pending.title_len] = '\0';
    }
    LauncherStatus status = LAUNCHER_OK;
    EnterCriticalSection(&ctx->lock);
    if (ctx->command_count >= WINDOW_COMMAND_CAPACITY) {
        status = LAUNCHER_QUEUE_FULL;
    } else {
        ctx->commands[ctx->command_count++] = pending;
    }
    LeaveCriticalSection(&ctx->lock);
    if (status == LAUNCHER_OK && ctx->hwnd != NULL) {
        PostMessageW(ctx->hwnd, WINDOW_WM_APPLY_COMMANDS, 0, 0);
    }
    return status;
}

static void close_platform(void* opaque) {
    PluginState* state = (PluginState*)opaque;
    if (state == NULL || state->context == NULL) return;
    WindowContext* ctx = (WindowContext*)state->context;
    apply_cursor(ctx, TRUE, FALSE);
    if (ctx->fullscreen) apply_fullscreen(ctx, FALSE);
    if (ctx->hwnd != NULL) {
        DestroyWindow(ctx->hwnd);
        ctx->hwnd = NULL;
    }
    MSG message;
    while (PeekMessageW(&message, NULL, 0, 0, PM_REMOVE)) {
    }
    if (ctx->frame_event != NULL) CloseHandle(ctx->frame_event);
    if (ctx->done_event != NULL) CloseHandle(ctx->done_event);
    DeleteCriticalSection(&ctx->lock);
    free(ctx);
    state->context = NULL;
}

#else

static LauncherStatus open_platform(void* opaque, LauncherString args) {
    (void)opaque;
    (void)args;
    return LAUNCHER_UNAVAILABLE;
}
static LauncherStatus run_platform(void* opaque, const LauncherPlatformRun* callbacks) {
    (void)opaque;
    (void)callbacks;
    return LAUNCHER_UNAVAILABLE;
}
static LauncherStatus command_platform(void* opaque, const LauncherWindowCommand* command) {
    (void)opaque;
    (void)command;
    return LAUNCHER_UNAVAILABLE;
}
static void close_platform(void* opaque) { (void)opaque; }

#endif

static const LauncherPlatform PLATFORM = {
    .abi = {sizeof(LauncherPlatform), LAUNCHER_ABI_VERSION},
    .open = open_platform,
    .run = run_platform,
    .command = command_platform,
    .close = close_platform,
};

static b32 plugin_init(EngineAPI* api, void* opaque) {
    if (api == NULL || opaque == NULL) return 0;
    PluginState* state = (PluginState*)opaque;
    if (state->api != NULL) return 0;
    state->api = api;
    if (!api->service_register(api, LAUNCHER_PLATFORM, LAUNCHER_ABI_VERSION,
                               (void*)&PLATFORM)) {
        state->api = NULL;
        return 0;
    }
    return 1;
}

static b32 plugin_update(ThreadCtx* ctx, void* opaque, f32 dt) {
    (void)ctx;
    (void)opaque;
    (void)dt;
    return 1;
}

static void plugin_shutdown(void* opaque) {
    if (opaque == NULL) return;
    PluginState* state = (PluginState*)opaque;
    if (state->context != NULL) close_platform(opaque);
    state->api = NULL;
}

static PluginDesc DESC = {
    .api_version = PLUGIN_API_VERSION,
    .struct_size = sizeof DESC,
    .name = "window",
    .version = 1,
    .state_size = sizeof(PluginState),
    .deps = { NULL },
    .init = plugin_init,
    .update = plugin_update,
    .shutdown = plugin_shutdown,
};

PLUGIN_EXPORT const PluginDesc* plugin_get_desc_window(void);
PLUGIN_EXPORT const PluginDesc* plugin_get_desc_window(void) { return &DESC; }
