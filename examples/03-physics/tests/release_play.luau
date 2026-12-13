test.click()
local ball = test.find("Ball")
local z = ball.z
test.frames(8)
test.expect(ball.z < z - 2, "the impulse carries the ball towards the stack")
test.expect(ball.y > 0, "the ball stays above the plane")
