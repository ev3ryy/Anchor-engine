--!strict
local M = {}

function M.start(world: World, self: any, me: Entity): ()
    local emitter = world:get_component(me, "particle_emitter")
    if emitter ~= nil then
        local fields: ParticleEmitterFields? = emitter
        if fields ~= nil then
            local _playing: boolean = fields.playing
        end
    end
    local effect: ParticleEffect = particles.play("11111111-1111-4111-8111-111111111111", {
        parent = me,
        tint = vector.create(1, 0.5, 0.25),
        opacity = 0.8,
        rate_scale = 1.5,
        time_scale = 1.0,
        size_scale = 1.2,
        seed = 4,
    })
    effect:set_position(vector.create(0, 1, 0))
    effect:set_parent(nil)
    effect:set_tint(vector.create(1, 1, 1), 0.5)
    effect:set_rate_scale(2)
    effect:set_time_scale(0.5)
    effect:stop()
    particles.stop_all()
end

return M
