-- Shared geometry is built once. All scenery below a cell's marker inherits
-- that cell's lifetime; the bird and its moving backdrop are independent.
local M = {}
local cube = Mesh.cube()
local drum = Mesh.cylinder(1,1,10)
local ball = Mesh.sphere(1,10)
local ivory, ink, flame, brass = "#fff3c9", "#302640", "#ed5e37", "#ffc455"
local glow = Material.pbr("#140c22",0,1):with_emissive(vec3(2.4,1.15,0.34))

local function part(parent, mesh, color, x,y,z, sx,sy,sz, rotation)
    return spawn(mesh,color,{parent=parent,position=vec3(x,y,z),scale=vec3(sx,sy,sz),
        rotation=rotation or vec3(0,0,0),cast_shadow=false})
end

-- Flat-shaded, closed eight-sided spire. The same form works as a roof,
-- the tip of a fir or the underside of a floating island.
local function spire()
    local points = {}
    local function edge(i)
        local a = i * math.pi/4
        return vec3(math.cos(a),0,math.sin(a))
    end
    for i=0,7 do
        table.insert(points,edge(i))
        table.insert(points,vec3(0,1,0))
        table.insert(points,edge(i+1))
        table.insert(points,edge(i))
        table.insert(points,edge(i+1))
        table.insert(points,vec3(0,0,0))
    end
    return Mesh.triangles(points)
end
local cone = spire()

local function hoop()
    local v, idx = {}, {}
    for i=0,48 do
        local a = math.pi*2*i/48
        for _,r in {0.932,1} do
            table.insert(v,vec3(math.cos(a)*r,math.sin(a)*r,0))
        end
        if i>0 then
            local j=i*2-1
            for _,n in {j,j+1,j+2,j+2,j+1,j+3} do table.insert(idx,n) end
        end
    end
    return Mesh.custom(v,idx)
end
local ring = hoop()

-- A folded crane. The wing creases use deliberate flat colours, not a texture.
function M.kite()
    local body = group({name="Crane"})
    local wings, tips = {}, {}
    local function fold(parent,c,a,b,d)
        spawn(Mesh.triangles({a,b,d}), Material.unlit(c):with_double_sided(true), {parent=parent})
    end
    local neck = vec3(0.06,0.78,-1.05)
    local keel = vec3(0,-0.23,0.34)
    for _,side in {-1,1} do
        local ridge = vec3(side*0.24,0.14,0.55)
        local nose = vec3(0,0.12,-0.67)
        fold(body,flame,nose,ridge,keel)
        fold(body,if side==1 then "#ffc062" else ivory, ridge,neck,nose)
        fold(body,"#ee7033",ridge,neck,vec3(0,0.32,-0.41))
        fold(body,"#d13b25",neck,vec3(0.15,0.48,-1.51),vec3(side*0.15,0.49,-0.82))
        fold(body,"#fc6e36",keel,ridge,vec3(side*0.48,0.23,1.30))
        local pivot = group({parent=body})
        wings[side] = pivot
        local tip = vec3(side*1.93,0.22,0.14)
        tips[side] = group({parent=pivot,position=tip})
        local line = vec3(side*0.9,0.13,0.61)
        local back = vec3(side*0.35,0.10,1.02)
        fold(pivot,ivory,nose,tip,line)
        fold(pivot,"#f2a872",line,ridge,nose)
        fold(pivot,"#ffd9a1",line,ridge,back)
        fold(pivot,flame,tip,line,vec3(side*1.10,0.09,0.72))
    end
    return body,wings,tips
end

local function grove(root,x,z,h,accent)
    part(root,drum,ink,x,h*0.22,z,0.10,h*0.55,0.1)
    part(root,cone,"#183550",x,h*0.24,z,h*0.3,h*0.72,h*0.3)
    part(root,cone,accent,x,h*0.46,z,h*0.23,h*0.63,h*0.23)
end

local function island(n)
    local base = assert(find("Island"..n))
    local leaves = ({"#389495","#6ca56a","#cf4f50"})[n]
    part(base,drum,"#48375c",0,-1.26,0,4.45,2.15,3.8)
    part(base,cone,"#452d51",0,-2.30,0,4.45,6.6,3.8,vec3(math.pi,0,0))
    for i=0,7 do
        local a = i*math.pi/4
        local x,z = 3.8*math.cos(a),3.20*math.sin(a)
        local scale = 0.6+(i*3+n)%5*0.18
        part(base,ball,"#46365c",x,-1.48,z,scale,1.03*scale,scale)
        if i%2==0 then grove(base,x*0.76,z*0.78,1.5+(i+n)%3,leaves) end
    end
    -- Windmill, striped lighthouse, then the three roofs of the observatory.
    local tower = group({parent=base,position=vec3(0,0,0)})
    part(tower,drum,ink,0,3.4,0,1.37,0.25,1.37)
    part(tower,drum,glow,0,4.02,0,0.8,1.05,0.8)
    part(tower,cone,flame,0,4.48,0,1.40,1.34,1.40)
    part(tower,ball,brass,0,5.87,0,0.19,0.19,0.19)
    for i=0,7 do
        local angle = i*math.pi/4
        part(tower,drum,ink,math.sin(angle)*0.82,4.02,math.cos(angle)*0.82,0.05,1.1,0.05)
    end
    local rotor
    if n==1 then
        rotor = group({parent=tower,position=vec3(0,2.88,1.65)})
        for i=1,4 do
            local arm = group({parent=rotor,rotation=vec3(0,0,i*math.pi/2)})
            part(arm,cube,ink,0,1.35,0,0.08,2.7,0.08)
            part(arm,cube,ivory,0.24,1.77,0,0.43,1.8,0.07)
            part(arm,cube,flame,0.24,2.50,0.05,0.43,0.22,0.08)
        end
        part(rotor,ball,flame,0,0,0.12,0.31,0.31,0.31)
    elseif n==2 then
        for i=0,2 do part(tower,drum,flame,0,0.60+i*1.1,0,1.15,0.42,1.15) end
    else
        for i=1,2 do part(tower,cone,flame,0,1.2*i,0,2.5-i*0.35,1.1,2.5-i*0.35) end
    end
    return rotor
end

function M.arrival(anchor, n)
    local rotor = island(n)
    local gate = group({parent=anchor})
    part(gate,ring,Material.unlit("#5e3753"),0,0,-0.15,2.74,2.74,1)
    part(gate,ring,glow,0,0,0,2.62,2.62,1)
    local star = group({parent=gate})
    for i=0,3 do
        local stem = group({parent=star,rotation=vec3(0,0,i*math.pi/2)})
        part(stem,cone,glow,0,0,0,0.22,0.86,0.22)
        part(stem,cube,glow,0,2.70,0,0.38,0.38,0.18,vec3(0,0,math.pi/4))
    end
    local chime = anchor:particles({rate=0,life=0.69,speed={2,7},max=50,spread=math.pi,
        color={"#ffe49e","#ff996600"},blend="additive",size={0.19,0},gravity=vec3(0,-2,0)})
    return {anchor=anchor,gate=gate,star=star,rotor=rotor,chime=chime}
end

function M.clouds(anchor)
    -- Low-poly cloud banks, each cluster shares a mesh. Leave the centre lane clear.
    local offset = anchor:world_position().z/36
    for _,sign in {-1,1} do
        for j=1,3 do
            local x,z = sign*(12+(j*13)%7),j*12-24+sign*3.1
            for i=-2,2 do
                local r=2.7+1.05*math.cos(i*1.57+j+sign+offset)
                part(anchor,ball,if sign>0 then "#8978a9" else "#ab809f",
                    x+i*3.0,-5+r*0.37,z+math.cos(i)*2, r*1.38,r*0.72,r)
            end
        end
    end
end

return M
