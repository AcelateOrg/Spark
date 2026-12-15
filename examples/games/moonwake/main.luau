-- Moonwake: ring three wind bells. Wait for the next island to load rather
-- than scoring a missing target. Each gate follows an editable scene node.
local paper = require("./paper")
local names = {"Orchard Mill", "Ember Light", "Moon Temple"}
local slot = "moonwake_v1"
local craft, wings, tips, horizon
local gates = {}
local cleared, flying, waiting, phase = 0, false, false, 0
local clean, notice, ttl = 0, "", 0
local origin = vec3(18,6,126)
local direction = vec3(0,0,0)

local function refresh()
    for i, port in gates do
        port.gate.visible = i == cleared + 1
    end
end

local function loaded(cell)
    if cell.x~=0 or cell.z<0 or cell.z>3 then return end
    local i = 3-cell.z
    local center = assert(find("Bank" .. cell.z))
    paper.clouds(center)
    if i == 0 then return end
    gates[i] = paper.arrival(assert(find("Bell" .. i)), i)
    refresh()
end

local function restore()
    local state = save.get(slot, 0)
    if type(state) == "table" and (state.step==1 or state.step==2 or state.step==3)
       and type(state.x)=="number" and type(state.y)=="number" and type(state.z)=="number"
       and state.x>=2 and state.x<=34 and state.y>=1 and state.y<=13
       and math.floor(state.z/36)==3-state.step then
        cleared = state.step
        clean = if type(state.clean)=="number" then math.clamp(math.floor(state.clean),0,cleared) else 0
        craft.position = vec3(state.x,state.y,state.z)
    else
        cleared, clean = 0, 0
        craft.position = origin
    end
    flying, waiting, ttl = false, false, 0
    -- Start fresh ribbons after a restart instead of drawing across the map.
    for _,tip in tips do
        tip:trail({length_seconds=0.28,width=0.053,color="#ffcf96dd",color_end="#faa96c00"})
    end
    refresh()
    print("Moonwake: departing with "..cleared.." of 3 bells")
end

local function follow()
    local p = craft.position
    camera.position = p + vec3(0,2.2,7.6)
    camera:look_at(p + vec3(0,0,-10))
    horizon.position = camera.position + vec3(0,0,-115)
end

function start()
    input.bind("left", {"a","left","pad:left_x-"})
    input.bind("right", {"d","right","pad:left_x+"})
    input.bind("rise", {"w","up","pad:left_y+"})
    input.bind("dive", {"s","down","pad:left_y-"})
    input.bind("rush", {"space","pad:a"})
    input.bind("restart", {"r","pad:y"})
    graphics.shadows = false
    graphics.msaa = 1
    graphics.fxaa = true
    graphics.bloom = {threshold=0.93, strength=0.28}
    sky({top="#ada6f6",bottom="#fdb882",lighting=0.72})
    sun(vec3(-0.65,-0.75,-0.35),"#ffe6c6",1.58)
    fog("#d38dac",32,68)
    camera.fov, camera.far = 54, 220
    local dusk = Shader.load("dusk.wgsl")
    dusk.vertex = false
    horizon = spawn(Mesh.quad(360,190),Material.unlit("#ffffff"):with_shader(dusk):with_double_sided(true))
    craft,wings,tips = paper.kite()
    restore()
    follow()
    world.on("cell_loaded", loaded)
    world.on("cell_unloaded", function(c)
        if c.x==0 then gates[3-c.z] = nil end
    end)
    world.stream({folder="world",target=craft,radius=1,budget=1})
end

function fixed_update(dt)
    local steer = input.vector("left","right","dive","rise")
    if cleared == #names then return end
    if length(steer)>0.05 or input.action("rush") then flying=true end
    if not flying then return end
    local port = gates[cleared+1]
    if not port then return end
    local goal = port.anchor:world_position()
    local p = craft.position
    local boost = input.action("rush")
    local x = math.clamp(p.x+steer.x*dt*8,2,34)
    local y = math.clamp(p.y+steer.y*dt*6,1,13)
    local z = math.max(goal.z,p.z-dt*(if boost then 18 else 8))
    craft.position = vec3(x,y,z)
    local wasWaiting = waiting
    waiting = z == goal.z
    if waiting and (x-goal.x)^2 + (y-goal.y)^2 <= 2.05^2 then
        cleared += 1
        port.chime:burst(42)
        waiting = false
        if not wasWaiting then clean += 1 end
        notice = if wasWaiting then "Bell lit" else "Clean pass!"
        ttl = 1.15
        save.set(slot,{step=cleared,clean=clean,x=goal.x,y=goal.y,z=goal.z})
        sound.play("bell.wav",{volume=0.48,pitch=({1,1.25,1.5})[cleared]})
        refresh()
        print("Moonwake: "..names[cleared].." lit")
    end
    direction = steer
end

function update(dt)
    if input.action_pressed("restart") then
        save.delete(slot)
        restore()
        direction=vec3(0,0,0)
    end
    phase += dt
    ttl = math.max(0,ttl-dt)
    local beat = 0.1 + 0.19*math.sin(phase*3.3)
    for side,wing in wings do wing.rotation=vec3(0,0,side*beat) end
    local lean = if cleared==3 then 0 else direction.x
    craft.rotation = vec3(0.055*math.sin(phase*2),-lean*0.25,-lean*0.32)
    for _,port in gates do
        port.star.rotation = vec3(0,0,phase*0.56)
        if port.rotor then port.rotor.rotation=vec3(0,0,phase*0.65) end
    end
    follow()
end

local gold, white, panel = "#ffd381", "#fff4df", "#201936dd"
local function label(s,x,y,size,color,align)
    draw.text(s,x,y,{size=size,color=color,align=align or "left",shadow=true})
end

local function diamond(x,y,r,color)
    draw.polygon({x,y-r,x+r,y,x,y+r,x-r,y},color)
end

function render()
    local w,h = screen.width,screen.height
    local center = w/2
    local compact = w < 610
    -- The two top panels need 524 virtual units including their margins.
    local scale = math.min(1, w / 550)
    draw.push()
    draw.scale(scale)
    draw.rect(26,24,235,74,panel)
    draw.rect(26,24,4,74,gold)
    label("M O O N W A K E",46,46,19,white)
    for i=1,3 do
        local x=54+(i-1)*47
        if i<3 then draw.line(x,76,x+47,76,"#705771",2) end
        diamond(x,76,8,if i<=cleared then gold else "#7c6889")
        if i==cleared+1 then diamond(x,76,4,white) end
    end
    label(cleared.." / 3",235,76,17,gold,"right")
    draw.pop()
    if cleared==3 then
        draw.push()
        draw.translate(center,142)
        draw.scale(math.min(1,w/410))
        draw.rect(-190,0,380,107,panel)
        label("The sky is singing",0,37,32,white,"center")
        label("Clean passes: "..clean.." / 3    ·    R to fly again",0,76,18,gold,"center")
        draw.pop()
        return
    end
    local port = gates[cleared+1]
    local hint = if not flying then "Steer to launch" elseif waiting then "Line up with the star" else "Fly through the halo"
    if port then
        local p = port.anchor:world_position()
        local x,y = camera:world_to_screen(p)
        if x and y then
            -- Camera coordinates are physical pixels; the HUD uses a 720-unit canvas.
            x,y = x/screen.scale,y/screen.scale
            local edge = math.min(55,w/4)
            local sx,sy = math.clamp(x,edge,w-edge),math.clamp(y,120,h-100)
            if sx~=x or sy~=y then
                -- Point toward the hidden bell, even at a corner of the viewport.
                local angle = math.atan2(y-sy,x-sx)
                draw.push()
                draw.translate(sx,sy)
                draw.rotate(angle)
                diamond(0,0,19,panel)
                draw.polygon({-6,-8,10,0,-6,8},gold)
                draw.pop()
            end
        end
        local meters = math.floor(length(p-craft.position)+0.5)
        draw.push()
        draw.scale(scale)
        local right = w/scale
        draw.rect(right-263,24,237,74,panel)
        label(names[cleared+1],right-45,46,20,white,"right")
        label(meters.." m   /   "..hint,right-45,76,15,gold,"right")
        draw.pop()
    else
        draw.push()
        draw.scale(scale)
        label(if world.stats().errors>0 then "Island unavailable" else "Waiting for wind...",w/scale-32,49,19,white,"right")
        draw.pop()
    end
    if ttl>0 then label(notice,center,122,23,gold,"center") end
    if compact then
        draw.push()
        draw.translate(center,h)
        draw.scale(math.min(1,w/326))
        draw.rect(-152,-76,304,58,panel)
        label("A D   steer      W S   climb / dive",0,-60,17,white,"center")
        label("SPACE   rush      R   restart",0,-34,17,gold,"center")
        draw.pop()
    else
        draw.rect(center-270,h-64,540,40,panel)
        label("A D   steer      W S   climb / dive      SPACE   rush      R   restart",center,h-44,17,white,"center")
    end
end
