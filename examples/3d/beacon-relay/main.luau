-- Beacon Relay. Levels are ordinary editable scenes. Save only completed gates;
-- a checkpoint never contains a stale object handle or depends on a writable project.
local SLOT = "relay_v1"
local START = vec3(0, 0.9, 4)
local SPEED, JUMP, GRAVITY = 5.5, 7.5, 20
local rig, core, gate
local yaw, pitch, vy, elapsed = 0, 22, 0, 0
local names = { "TIDE STATION", "CLOUD SPIRE" }
local accents = { "#ffbf45", "#47f5da" }

-- Visible to the gameplay scenario; movement always goes through the controller.
hero, grounded, stage, charged, complete = nil, false, 1, false, false

local function decorate()
    local trim = Material.unlit(accents[stage])
    local city = if stage == 1 then "#28506e" else "#4b386c"
    local post = find("SignalPost")
    spawn(Mesh.box(0.52,0.28,0.52), trim, {parent = post, position = vec3(0,1.35,0)})
    for _, sign in {-1,1} do
        -- A receding skyline outside the playable deck.
        for i = 1, 13 do
            local h = 2 + (7*i + stage) % 9
            local x,z = sign*(11 + (i*3)%5), 10 - 3.2*i
            spawn(Mesh.box(2.4,h,2.4), city, {position = vec3(x,h/2-4,z)})
            spawn(Mesh.box(2.4,0.09,2.4), trim, {position = vec3(x,h-4,z)})
        end
        for i = 0, 7 do
            spawn(Mesh.box(0.12,0.04,0.7), trim, {position = vec3(core.x+sign*0.68,0.03,5-i*1.6)})
        end
    end
    spawn(Mesh.box(110,0.3,110),city,{position = vec3(0,-8,0)})
    core.material = trim
    gate.color = "#fa755e"
end

local function enter(room, finished)
    if rig then rig:stop() end
    if room == 1 then
        scene.load("scenes/main.scene", { replace = true })
    else
        scene.load("scenes/relay.scene", { replace = true })
    end
    stage, complete, charged, grounded = room, finished, finished, false
    yaw, pitch, vy, elapsed = 0, 22, 0, 0
    core, gate = find("Core"), find("Gate")
    sky({ top = if stage == 1 then "#204380" else "#442866",
          bottom = if stage == 1 then "#ffce95" else "#f89394", lighting = 0.8 })
    decorate()

    hero = group({ name = "Courier", position = if finished then vec3(gate.x,0.9,-6.8) else START,
        body = {type = "kinematic", shape = "capsule", radius = 0.35, height = 1.8} })
    spawn(Mesh.cylinder(0.32,1.05), "#ff7c46", {parent=hero, position=vec3(0,-0.13,0)})
    spawn(Mesh.sphere(0.38), "#fff5d5", {parent=hero, position=vec3(0,0.52,0)})
    spawn(Mesh.box(0.55,0.18,0.20), "#202d4d", {parent=hero, position=vec3(0,0.55,-0.26)})
    spawn(Mesh.box(0.43,0.48,0.20), "#1c2943", {parent=hero, position=vec3(0,0.05,0.30)})
    spawn(Mesh.box(0.28,0.08,0.05), Material.unlit(accents[room]), {parent=hero, position=vec3(0,0.13,0.41)})
    for _, foot in {-1,1} do
        spawn(Mesh.box(0.23,0.32,0.32), "#28314c", {parent=hero, position=vec3(foot*0.16,-0.73,0)})
    end
    rig = camera.rig({mode="orbit", target=hero, distance=6, yaw=yaw, pitch=pitch,
        min_pitch=-10, max_pitch=65, collision=true, collision_radius=0.3})
    if finished then
        core.visible = false
        gate.color = "#7be99b"
    end
    print(string.format("RELAY entered=%d complete=%s post=%.1f", stage, tostring(complete), find("SignalPost").x))
end

function start()
    input.bind({
        left = {"a","left","pad:left_x-"}, right = {"d","right","pad:left_x+"},
        forward = {"w","up","pad:left_y+"}, back = {"s","down","pad:left_y-"},
        jump = {"space","pad:a"}, restart = {"r","pad:y"},
    })
    graphics.tonemap = "aces"
    graphics.shadow_distance = 42
    graphics.msaa = 1
    camera.fov, camera.far = 60, 160
    local saved = save.get(SLOT, 1)
    enter(if saved == 2 or saved == 3 then 2 else 1, saved == 3)
end

function fixed_update(dt)
    if complete then return end
    local wish = input.vector("left", "right", "back", "forward")
    local a = math.rad(yaw)
    local move = vec3(math.cos(a),0,-math.sin(a))*wish.x + vec3(-math.sin(a),0,-math.cos(a))*wish.y
    if length(move) > 1 then move = normalize(move) end
    vy = if grounded then (if input.action_pressed("jump") then JUMP else -1) else vy - GRAVITY*dt
    local _, landed = hero:move((move*SPEED + vec3(0,vy,0))*dt)
    grounded = landed
    if grounded and vy < 0 then vy = 0 end
    if length(move) > 0.05 then hero:look_at(hero.position + move) end
    if hero.y < -6 then
        hero.position, vy, grounded = START, 0, false
    end
end

function update(dt)
    if input.action_pressed("restart") then
        save.delete(SLOT)
        enter(1, false)
        return
    end
    if complete then return end
    elapsed += dt
    local mx, my = input.mouse_delta()
    local rx, ry = input.pad_axis("right_x"), input.pad_axis("right_y")
    if input.mouse_down("right") or math.abs(rx)+math.abs(ry) > 0.05 then
        yaw -= mx*0.22 + rx*110*dt
        pitch = math.clamp(pitch + my*0.22 + ry*110*dt, -10, 65)
        rig:set({yaw=yaw, pitch=pitch})
    end
    if not charged then
        core:rotate_y(1.7*dt)
        core.y = 2.08 + math.sin(elapsed*3)*0.13
        if grounded and hero.y > 1.65 and math.abs(hero.x-core.x)<1.36 and math.abs(hero.z-core.z)<1.36 then
            charged = true
            core.visible = false
            gate.color = "#7be99b"
            rig:shake(0.16)
            print("RELAY charged=" .. stage)
        end
    elseif grounded and math.abs(hero.x-gate.x)<1.52 and math.abs(hero.z-gate.z)<0.85 then
        if stage == 1 then
            enter(2, false)
            save.set(SLOT, 2)
        else
            complete = true
            save.set(SLOT, 3)
            print("RELAY finished")
        end
    end
end

function render()
    local accent = accents[stage]
    local objective = if complete then "Signal restored.  R to replay"
        elseif charged then "Walk through the green gate"
        else "Jump onto the glowing pedestal"
    draw.rect(14,14,310,78,"#111833e8")
    draw.rect(14,14,4,78,accent)
    draw.text(string.format("%02d / 02    %s", stage, names[stage]),28,24,{size=15,color=accent})
    draw.text(objective,28,47,{size=18,color="#fff8ed"})
    draw.rect(28,78,270,3,"#535579")
    local steps = (stage-1)*2 + (if complete then 2 elseif charged then 1 else 0)
    if steps > 0 then draw.rect(28,78,67.5*steps,3,accent) end
    draw.text("WASD  move     Space  jump     RMB  orbit     R  restart",18,screen.height-34,
              {size=15, shadow=true, color="#ffffff"})
end
