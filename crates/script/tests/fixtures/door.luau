--!native
--!strict
local Door = {}

export type DoorState = {
    open: boolean,
    timer: number,
}

function Door.start(world: any, self: DoorState, me: any): ()
    self.open = false
    self.timer = 0
end

function Door.update(world: any, self: DoorState, dt: number, me: any): ()
    self.timer += dt
    if self.timer > 2 then
        self.open = not self.open
        self.timer = 0
    end
end

return Door
