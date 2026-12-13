test.frames(60)
test.expect(torch.count > 0, "the torch has live particles")
torch.emitting = false
test.wait_until(function() return torch.count == 0 end, 6, "old particles expire")
local ok = pcall(function() torch.emitting = true end)
test.expect(not ok, "expired handles cannot revive a retired emitter")
