--!strict
local M = {}

function M.update(world: World, self: any, dt: number, me: Entity): ()
    local width: number, height: number = ui.size()
    local rect: UiRect = { x = 20, y = 20, w = width * 0.5, h = 24 }
    ui.layer("hud", 10)
    ui.push_clip(rect)
    ui.rect(rect, {
        color = vector.create(0.1, 0.12, 0.16),
        opacity = 0.9,
        radius = { tl = 4, tr = 4, br = 4, bl = 4 },
        border_width = 1,
        border_color = vector.create(0.4, 0.4, 0.45),
        shadow = { blur = 6, x = 0, y = 2, opacity = 0.4 },
    })
    ui.line(0, 0, width, 0, 1, { color = vector.create(1, 1, 1), opacity = 0.5 })
    ui.polyline({ { x = 0, y = 0 }, { x = 10, y = 10 } }, 2, { color = vector.create(1, 0, 0) })
    ui.image("11111111-1111-4111-8111-111111111111", rect, {
        uv = { u0 = 0, v0 = 0, u1 = 1, v1 = 1 },
        tint = vector.create(1, 1, 1),
        opacity = 1,
        nearest = false,
        slice = 2,
    })
    ui.text("Health", vector.create(24, 24), {
        size = 16,
        color = vector.create(1, 1, 1),
        font = "22222222-2222-4222-8222-222222222222",
        weight = "bold",
        align = "left",
        wrap_width = 200,
        outline = { width = 1, color = vector.create(0, 0, 0), opacity = 1 },
        shadow = { x = 1, y = 1, opacity = 0.5 },
    })
    local clicked: boolean = ui.button("play", rect, "Play", { enabled = true })
    local checked: boolean = ui.checkbox("enabled", rect, "Enabled", false)
    local value: number = ui.slider("volume", rect, 0.5, 0, 1)
    local text: string = ui.text_input("name", rect, "Player", {
        placeholder = "Name",
        max_length = 32,
        enabled = true,
    })
    local hovered: boolean = ui.hovered("play")
    local focused: boolean = ui.focused("name")
    ui.focus("name")
    ui.release_focus()
    ui.set_pointer_mode("free")
    ui.pop_clip()
    local _ = { clicked, checked, value, text, hovered, focused, me, dt, height }
end

return M
