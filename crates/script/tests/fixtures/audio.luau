--!strict
local M = {}

function M.start(world: World, self: any, me: Entity): ()
    local sound = audio.play("11111111-1111-4111-8111-111111111111", {
        bus = "music",
        volume = 0.5,
        pitch = 1.2,
        loop = true,
        parent = me,
        spatial = true,
        min_distance = 2,
        max_distance = 20,
        priority = 3,
    })
    sound:set_volume(0.25)
    sound:set_pitch(0.8)
    sound:set_position(vector.create(1, 2, 3))
    sound:set_parent(nil)
    sound:stop()
    me:play_audio()
    me:stop_audio()
    audio.set_bus_volume("sfx", 0.5)
    audio.stop_all()
end

function M.update(world: World, self: any, dt: number, me: Entity): ()
    if world.tick < 0 then
        me:play_audio()
    end
end

return M
