--!native
--!strict
local Player = {}

export type PlayerState = {
    shots: number,
}

function Player.start(world: World, self: PlayerState, me: Entity): ()
    self.shots = 0
end

function Player.update(world: World, self: PlayerState, dt: number, me: Entity): ()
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
        game:call("fire", me, world:position(me))
    end
end

return Player
