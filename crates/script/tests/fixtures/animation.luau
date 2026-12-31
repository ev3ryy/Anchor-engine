--!strict
local M = {}

function M.start(world: World, self: any, me: Entity): ()
    local animator = world:get_component(me, "animator")
    if animator ~= nil then
        local fields: AnimatorFields? = animator
        if fields ~= nil then
            local _playing: boolean = fields.playing
        end
    end
    local attachment = world:get_component(me, "joint_attachment")
    if attachment ~= nil then
        local fields: JointAttachmentFields? = attachment
        if fields ~= nil then
            local _joint: string = fields.joint
        end
    end
    local clip = "22222222-2222-4222-8222-222222222222"
    animation.play(me, clip, { looping = "loop", speed = 1.0 })
    animation.crossfade(me, clip, { duration = 0.25, looping = "ping_pong", speed = 0.5 })
    animation.pause(me)
    animation.pause(me, false)
    animation.set_speed(me, 2.0)
    local layer: AnimationLayer = animation.add_layer(me, clip, {
        weight = 0.5,
        looping = "once",
        speed = 1.0,
    })
    animation.set_ik_goal(me, "hand", vector.create(1.0, 2.0, 3.0), {
        kind = "aim",
        weight = 1.0,
        twist = 0.25,
        pole = vector.create(1, 0, 0),
        forward = vector.create(0, 0, -1),
        offset = vector.create(0, 0, 0.1),
        up = vector.create(0, 1, 0),
    })
    animation.set_ik_goal(me, "foot", vector.create(1.0, 0.0, 0.0), {
        kind = "two_bone",
        start = "root",
        mid = "knee",
        pole = vector.create(0, 0, 1),
        mid_axis = vector.create(1, 0, 0),
        soften = 0.5,
        weight = 0.75,
        twist = -0.5,
    })
    animation.clear_ik_goal(me, "hand")
    animation.remove_layer(me, layer)
    animation.stop(me)
end

return M
