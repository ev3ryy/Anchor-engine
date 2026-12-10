--!native
--!strict
local Door = {}

export type DoorState = {
    open: boolean,
    timer: number,
}

function Door.start(world: World, self: DoorState, me: Entity): ()
    self.open = false
    self.timer = 0
end

function Door.update(world: World, self: DoorState, dt: number, me: Entity): ()
    self.timer += dt
    if self.timer > 2 then
        self.open = not self.open
        self.timer = 0
    end
    local lift = if self.open then 2 else 0
    me:set_position(vector.create(0, lift, 0))
end

return Door
