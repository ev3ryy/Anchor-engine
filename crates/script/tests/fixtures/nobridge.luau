--!native
--!strict
-- A project without a bridge never sees `game`; this fixture only uses the engine API.
local Plain = {}

function Plain.update(world: World, self: any, dt: number, me: Entity): ()
    local hit = world:raycast(world:position(me), vector.create(0, -1, 0), 10, "world")
    if hit ~= nil then
        world:debug_line(world:position(me), hit.point, vector.create(0, 1, 0))
    end
end

return Plain
