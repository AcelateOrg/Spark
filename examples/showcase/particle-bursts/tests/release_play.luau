test.frames(3)
local amber = test.find("Ember"):particles()
local ice = test.find("Ice"):particles()
test.expect(amber.count == 4096 and ice.count == 4096, "both fountain showers are alive")

-- Deliberately overlap a smaller shower. The second call falls back without re-emitting the first.
local owner = group({ name = "Overlap" })
local batch = owner:particles({ rate = 0, life = 0.25, blend = "additive", max = 12 })
test.expect(batch:burst_gpu(7), "a single eligible shower prepares the vertex shader")
test.frames(6)
test.expect(not batch:burst_gpu(8) and batch.count == 12, "one fallback, capped at 12")
test.frames(10)
test.expect(batch.count == 5, "earlier particles keep their ages on fallback")
test.frames(6)
test.expect(batch.count == 0, "the newer particles finish independently")

test.tap("c")
test.frames(3)
test.expect(amber.compute and ice.compute, "both fountains request persistent simulation")
test.expect(amber.count > 4096 and amber.count <= 6144, "rate and pulse overlap the existing shower")
local live = amber.count
test.tap("space")
test.expect(not amber.compute and amber.count >= live, "the stream survives a switch to CPU")
