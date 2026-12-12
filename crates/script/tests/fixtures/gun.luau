--!native
--!strict
local Gun = {}

export type GunState = {
    cooldown: number,
}

function Gun.start(world: World, self: GunState, me: Entity): ()
    self.cooldown = 0
end

function Gun.update(world: World, self: GunState, dt: number, me: Entity): ()
    self.cooldown -= dt
    if not world:mouse_pressed("left") then
        return
    end
    if self.cooldown > 0 then
        return
    end
    self.cooldown = 0.25

    local lift = if world:key_down("space") then 1.5 else 1.6
    local origin = world:position(me) + vector.create(0, lift, 0)
    local hit = world:raycast(origin, vector.create(0, -1, 0), 100, "prop")
    if hit ~= nil then
        world:debug_line(origin, hit.point, vector.create(1, 0, 0))
        hit.entity:apply_impulse_at(hit.point, vector.create(0, 0, -5))
    end

    for _, other in world:overlaps_sphere(origin, 2) do
        if other ~= me then
            local velocity = world:linear_velocity(other)
            if velocity ~= nil and vector.magnitude(velocity) > 10 then
                other:set_linear_velocity(vector.create(0, 0, 0))
            end
        end
    end

    for _, contact in world:contacts() do
        if contact.began and not contact.sensor and (contact.a == me or contact.b == me) then
            world:debug_line(world:position(contact.a), world:position(contact.b), vector.create(0, 1, 0))
        end
    end

    local dx, dy = world:mouse_delta()
    local _, wheel = world:scroll()
    if dx ~= 0 or dy ~= 0 or wheel ~= 0 or world:key_pressed("w") then
        world:debug_line(vector.create(0, 0, 0), vector.create(0, 1, 0), vector.create(0, 0, 1))
    end
    if world:mouse_down("right") or world:mouse_released("right") or world:key_released("w") then
        world:debug_line(vector.create(0, 0, 0), vector.create(1, 0, 0), vector.create(0, 1, 0))
    end
end

return Gun
