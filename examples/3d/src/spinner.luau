-- A script attached to an object (see [node.script] in scenes/main.scene). `self` is this object's instance:
-- the props below (set per object in the scene), `self.object`, and anything you store on it.

local Spinner = {}
Spinner.props = { speed = 1 }   -- turns per ~6 seconds; shown in the editor's inspector

function Spinner:update(dt)
    self.object:rotate_y(self.speed * dt)
end

return Spinner
