--!native
--!strict
local Bridge = {}

export type BridgeState = {
    shots: number,
}

function Bridge.start(world: World, self: BridgeState, me: Entity): ()
    self.shots = 0
end

function Bridge.update(world: World, self: BridgeState, dt: number, me: Entity): ()
    if game == nil then
        return
    end
    local state = game:state(me)
    local health = state.health
    if type(health) == "number" and health <= 0 then
        return
    end
    if world:mouse_pressed("left") then
        self.shots += 1
        game:call("fire", me, vector.create(0, 1.6, 0))
    end
end

return Bridge
