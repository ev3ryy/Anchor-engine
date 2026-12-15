--!native
--!strict
-- A project component is addressed by name, read through `world`, written through a handle.
local Components = {}

export type ComponentState = {
    seen: number,
}

function Components.start(world: World, self: ComponentState, me: Entity): ()
    self.seen = 0
    for _, name in world:component_names() do
        assert(type(name) == "string")
    end
end

function Components.update(world: World, self: ComponentState, dt: number, me: Entity): ()
    local health = world:get_component(me, "health")
    if health ~= nil and type(health.current) == "number" and health.current <= 0 then
        me:despawn()
        return
    end

    for _, entity in world:query({ "health", "character" }) do
        self.seen += 1
        if world:has(entity, "health") then
            entity:set_component("health", { current = 100 })
        end
    end

    world:for_each({ "script" }, function(entity: Entity)
        world:debug_line(world:position(entity), world:position(entity) + vector.create(0, 1, 0))
    end)

    local hit = world:shape_cast(
        { shape = "sphere", radius = 0.25 },
        world:position(me),
        nil,
        vector.create(0, -1, 0),
        2,
        "world"
    )
    if hit ~= nil then
        me:set_position(hit.point)
    end
end

return Components
