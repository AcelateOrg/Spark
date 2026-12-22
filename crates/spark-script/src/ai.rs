//! `ai`: behavior trees, perception and steering helpers for game agents.
//!
//! The nodes, the blackboard and the perception handles are plain Luau tables on top of `nav` and the physics queries:
//! a tree tick only calls the script's actions, and nothing here reads the wall clock or uses random numbers.

use mlua::{Lua, Value};

use crate::convert::LuaResult;
use crate::types::Obj;

/// The Luau implementation. It is one chunk so `ai` has no per-call bridge cost; the public surface is documented in
/// `docs/spark.d.luau`.
const PRELUDE: &str = r#"
local object_key = ...
local ai = {}

-- Distances are metres and speeds m/s, like nav.
local MOVE_SPEED = 3.0          -- the same default as nav.go, so ai.move_to without a speed behaves like nav
local ARRIVE_RADIUS = 0.15      -- close enough to a goal for patrol and move_to (m)
local SLOW_RADIUS = 2.0         -- arrival easing starts this far from the goal (m)
local SLOW_MIN_FRACTION = 0.25  -- the slowest speed is this fraction of the requested one
local SPEED_STEP = 0.2          -- reissue nav.go only when the wanted speed changes by this fraction
local REPATH_DISTANCE = 0.05    -- a moved vector target re-plans only after this much (m)
local FLEE_DISTANCE = 8.0       -- how far ahead a fleeing agent aims (m)
local FLEE_SEARCH = 4.0         -- nav.nearest reach for a flee goal (m)
local FLEE_ANGLES = { 0, 30, -30, 60, -60, 90, -90 } -- candidate turns away from the threat, in degrees
local SEPARATION_RADIUS = 1.2   -- groups push each other apart inside this distance (m)
local SEPARATION_STRENGTH = 1.0 -- default push; 0 turns separation off
local NOISE_LOUDNESS = 1.0      -- default loudness of ai.noise; it multiplies the hearing range
local PERCEIVABLE_TAG = "perceivable" -- default tag visible() searches for
local SIGHT_RANGE = 20.0        -- default sight range (m)
local SIGHT_FOV = 90.0          -- default field of view (degrees)
local FULL_CIRCLE_DEG = 360.0   -- this field of view sees all around, without a cone test
local HEARING_RANGE = 10.0      -- default hearing range (m)
local PERCEPTION_MEMORY = 6.0   -- default seconds a last-known position stays in memory
local MIN_RANGE = 1e-4          -- closer than this a target sits on the perceiver and its direction means nothing
local CONE_EPSILON = 1e-6       -- a target exactly on the cone edge still counts as seen
local MIN_OFFSET = 1e-4         -- a smaller group offset has no push direction
local MIN_PUSH = 1e-6           -- a smaller summed separation is numerical dust, not a move

local function finite(value, what)
    if type(value) ~= "number" or value ~= value or value == math.huge or value == -math.huge then
        error(what .. ": expected a finite number, got " .. tostring(value), 3)
    end
    return value
end

local function non_negative(value, what)
    finite(value, what)
    if value < 0 then error(what .. ": must be 0 or more, got " .. tostring(value), 3) end
    return value
end

local function positive(value, what)
    finite(value, what)
    if value <= 0 then error(what .. ": must be greater than 0, got " .. tostring(value), 3) end
    return value
end

local function optional(value, default, what)
    if value == nil then return default end
    return finite(value, what)
end

local function keys(t, allowed, what)
    if type(t) ~= "table" then error(what .. ": expected a table", 4) end
    for key in pairs(t) do
        if not allowed[key] then
            local names = {}
            for name in pairs(allowed) do names[#names + 1] = name end
            table.sort(names)
            error(what .. ": unknown key '" .. tostring(key) .. "' (allowed: " .. table.concat(names, ", ") .. ")", 4)
        end
    end
end

local function alive(obj)
    if type(obj) ~= "userdata" then return false end
    local ok, exists = pcall(function() return obj:exists() end)
    return ok and exists
end

-- State kept per object. Every find() returns a new handle of the same object, so the key is the object's identity
-- (with its generation: a reused slot is another object), never the handle.
local SWEEP_AT = 64 -- entries before destroyed objects are first looked for

local PerObject = {}
PerObject.__index = PerObject

local function per_object()
    return setmetatable({ entries = {}, count = 0, sweep_at = SWEEP_AT, loose = setmetatable({}, { __mode = "k" }) }, PerObject)
end

function PerObject:get(obj)
    local key = object_key(obj)
    if key == nil then return self.loose[obj] end
    local entry = self.entries[key]
    return entry and entry.value
end

function PerObject:set(obj, value)
    local key = object_key(obj)
    if key == nil then
        self.loose[obj] = value
        return
    end
    local entry = self.entries[key]
    if value == nil then
        if entry ~= nil then
            self.entries[key] = nil
            self.count -= 1
        end
    elseif entry ~= nil then
        entry.value = value
    else
        if self.count >= self.sweep_at then
            for k, e in pairs(self.entries) do
                if not alive(e.obj) then
                    self.entries[k] = nil
                    self.count -= 1
                end
            end
            self.sweep_at = math.max(SWEEP_AT, self.count * 2)
        end
        self.entries[key] = { obj = obj, value = value }
        self.count += 1
    end
end

local function as_point(value, what)
    if type(value) == "userdata" then
        if not alive(value) then error(what .. ": the object was destroyed", 3) end
        return value:world_position()
    end
    if typeof(value) == "vector" then return value end
    error(what .. ": expected a vector or an Object, got " .. typeof(value), 3)
end

-- Navigation is horizontal, so arrival is measured on the ground plan; the agent's origin is at its body centre.
local function flat_distance(a, b)
    local dx, dz = a.x - b.x, a.z - b.z
    return math.sqrt(dx * dx + dz * dz)
end

local function status_of(result, what)
    if result == true then return "success" end
    if result == false then return "failure" end
    if result == "success" or result == "failure" or result == "running" then return result end
    error(what .. ': returned ' .. tostring(result) .. ', expected "running", "success" or "failure"', 3)
end

-- ---------------------------------------------------------------- behavior trees

local NODE_KINDS = {
    selector = true, sequence = true, parallel = true, inverter = true, succeeder = true,
    ["repeat"] = true, cooldown = true, wait = true, condition = true, action = true,
}

local function build_node(spec, nodes, what)
    if type(spec) == "function" then
        local node = { kind = "action", fn = spec }
        node.id = #nodes + 1
        nodes[node.id] = node
        return node
    end
    if type(spec) ~= "table" then
        error(what .. ": a node is a table or a function, got " .. typeof(spec), 4)
    end
    local kind = spec[1]
    if type(kind) ~= "string" or not NODE_KINDS[kind] then
        local names = {}
        for name in pairs(NODE_KINDS) do names[#names + 1] = name end
        table.sort(names)
        error(what .. ": unknown node type '" .. tostring(kind) .. "' (use " .. table.concat(names, ", ") .. ")", 4)
    end
    local node = { kind = kind, children = {} }
    node.id = #nodes + 1
    nodes[node.id] = node

    if kind == "selector" or kind == "sequence" or kind == "parallel" then
        for i = 2, #spec do node.children[#node.children + 1] = build_node(spec[i], nodes, what) end
        if #node.children == 0 then error(what .. ": '" .. kind .. "' needs at least one child", 4) end
    elseif kind == "inverter" or kind == "succeeder" then
        if #spec ~= 2 then error(what .. ": '" .. kind .. "' takes exactly one child", 4) end
        node.child = build_node(spec[2], nodes, what)
    elseif kind == "repeat" then
        if #spec ~= 3 then error(what .. ': "repeat" is { "repeat", n, child }', 4) end
        local count = spec[2]
        finite(count, what .. ": repeat count")
        if count < 0 or count ~= math.floor(count) then error(what .. ": repeat count must be a whole number 0 or more", 4) end
        node.count = count
        node.child = build_node(spec[3], nodes, what)
    elseif kind == "cooldown" then
        if #spec ~= 3 then error(what .. ': "cooldown" is { "cooldown", seconds, child }', 4) end
        node.seconds = non_negative(spec[2], what .. ": cooldown seconds")
        node.child = build_node(spec[3], nodes, what)
    elseif kind == "wait" then
        if #spec > 3 then error(what .. ': "wait" is { "wait", seconds } or { "wait", seconds, child }', 4) end
        node.seconds = non_negative(spec[2], what .. ": wait seconds")
        if spec[3] ~= nil then node.child = build_node(spec[3], nodes, what) end
    else
        if #spec ~= 2 then error(what .. ': "' .. kind .. '" is { "' .. kind .. '", fn }', 4) end
        if type(spec[2]) ~= "function" then error(what .. ": '" .. kind .. "' needs a function", 4) end
        node.fn = spec[2]
    end
    return node
end

local function node_state(ctx, node)
    local state = ctx.states[node.id]
    if state == nil then
        state = {}
        ctx.states[node.id] = state
    end
    return state
end

local tick_node

local function tick_leaf(node, ctx)
    local ok, result = pcall(node.fn, ctx.agent, ctx.board, ctx.dt)
    if not ok then error(result, 0) end
    if node.kind == "condition" and type(result) == "boolean" then
        return result and "success" or "failure"
    end
    return status_of(result, "ai tree " .. node.kind)
end

tick_node = function(node, ctx)
    local kind = node.kind
    if kind == "action" or kind == "condition" then
        return tick_leaf(node, ctx)
    end

    local state = node_state(ctx, node)
    if kind == "selector" then
        -- Reactive: start from the first child every tick. A higher-priority condition that became true must be able
        -- to interrupt the running branch; children below the one that runs are not ticked. Each child keeps its own
        -- running state, so the branch itself resumes where it stopped.
        for index = 1, #node.children do
            local result = tick_node(node.children[index], ctx)
            if result == "running" then
                return "running"
            elseif result == "success" then
                return "success"
            end
        end
        return "failure"
    elseif kind == "sequence" then
        local index = state.index or 1
        -- Conditions are gates: when the sequence resumes at a running action, re-check the conditions above it. A
        -- guard whose "sees the player" turns false then leaves its chase branch instead of chasing forever.
        for i = 1, index - 1 do
            if node.children[i].kind == "condition" and tick_node(node.children[i], ctx) ~= "success" then
                state.index = nil
                return "failure"
            end
        end
        while index <= #node.children do
            local result = tick_node(node.children[index], ctx)
            if result == "running" then
                state.index = index
                return "running"
            elseif result == "failure" then
                state.index = nil
                return "failure"
            end
            index = index + 1
        end
        state.index = nil
        return "success"
    elseif kind == "parallel" then
        local failed, running = false, false
        for _, child in ipairs(node.children) do
            local result = tick_node(child, ctx)
            if result == "failure" then failed = true elseif result == "running" then running = true end
        end
        if failed then return "failure" elseif running then return "running" else return "success" end
    elseif kind == "inverter" then
        local result = tick_node(node.child, ctx)
        if result == "success" then return "failure" elseif result == "failure" then return "success" end
        return "running"
    elseif kind == "succeeder" then
        local result = tick_node(node.child, ctx)
        if result == "running" then return "running" end
        return "success"
    elseif kind == "repeat" then
        local result = tick_node(node.child, ctx)
        if result == "failure" then
            state.done = nil
            return "failure"
        elseif result == "success" then
            state.done = (state.done or 0) + 1
            if node.count > 0 and state.done >= node.count then
                state.done = nil
                return "success"
            end
            -- One pass per tick, so a repeat of an instant action cannot spin forever.
            return "running"
        end
        return "running"
    elseif kind == "cooldown" then
        if state.ready ~= nil and ctx.clock < state.ready then return "failure" end
        local result = tick_node(node.child, ctx)
        if result ~= "running" then state.ready = ctx.clock + node.seconds end
        return result
    elseif kind == "wait" then
        if state.waiting == nil then state.waiting = true end
        if state.waiting then
            state.elapsed = (state.elapsed or 0) + ctx.dt
            if state.elapsed < node.seconds then return "running" end
            state.elapsed = 0
            state.waiting = false
        end
        if node.child ~= nil then
            local result = tick_node(node.child, ctx)
            if result ~= "running" then state.waiting = true end
            return result
        end
        state.waiting = true
        return "success"
    end
    error("ai tree: unknown node '" .. tostring(kind) .. "'", 2)
end

local BehaviorTree = {}
BehaviorTree.__index = BehaviorTree

function BehaviorTree:tick(agent, dt)
    if agent == nil then error("tree:tick: expected an agent object", 2) end
    dt = dt or time.dt
    non_negative(dt, "tree:tick: dt")
    local state = self._agents:get(agent)
    if state == nil then
        state = { clock = 0, states = {}, board = {} }
        self._agents:set(agent, state)
    end
    state.clock = state.clock + dt
    local ctx = { agent = agent, board = state.board, states = state.states, clock = state.clock, dt = dt }
    return tick_node(self._root, ctx)
end

function BehaviorTree:blackboard(agent)
    if agent == nil then error("tree:blackboard: expected an agent object", 2) end
    local state = self._agents:get(agent)
    if state == nil then
        state = { clock = 0, states = {}, board = {} }
        self._agents:set(agent, state)
    end
    return state.board
end

function BehaviorTree:reset(agent)
    if agent == nil then
        self._agents = per_object()
    else
        self._agents:set(agent, nil)
    end
end

function ai.tree(root)
    local nodes = {}
    local built = build_node(root, nodes, "ai.tree")
    return setmetatable({ _root = built, _nodes = nodes, _agents = per_object() }, BehaviorTree)
end

-- ---------------------------------------------------------------- perception

local Perception = {}
Perception.__index = Perception
local perceptions = setmetatable({}, { __mode = "k" })

local function memory_of(section)
    if section == nil then return PERCEPTION_MEMORY end
    return section.memory or PERCEPTION_MEMORY
end

local origin_now = world.origin

-- A remembered point after the origin of the world has moved.
local function place_of(record)
    return place_of(record) + (record.origin - origin_now())
end

local function remember(self, target, position)
    self.memory:set(target, { position = position, origin = origin_now(), at = time.elapsed })
end

function Perception:sees(target)
    local sight = self.sight
    if sight == nil or not alive(self.obj) or not alive(target) or target == self.obj then return false end
    local origin = self.obj:world_position()
    local point = target:world_position()
    local range = distance(origin, point)
    if range > sight.range then return false end
    if range > MIN_RANGE then
        local dir = normalize(point - origin)
        if sight.fov_deg < FULL_CIRCLE_DEG then
            local half = math.rad(sight.fov_deg * 0.5)
            if dot(self.obj:forward(), dir) < math.cos(half) - CONE_EPSILON then return false end
        end
        local hit = raycast(origin, dir, range, { ignore = self.obj, layers = sight.layers })
        if hit ~= nil and hit.object ~= target then return false end
    end
    remember(self, target, point)
    return true
end

function Perception:visible()
    local sight = self.sight
    if sight == nil or not alive(self.obj) then return {} end
    local out, seen = {}, {}
    local function consider(target)
        if target ~= self.obj and not seen[target.id] and alive(target) and self:sees(target) then
            seen[target.id] = true
            out[#out + 1] = target
        end
    end
    if sight.targets ~= nil then
        for _, target in ipairs(sight.targets) do consider(target) end
    else
        for _, target in ipairs(find_all_tagged(sight.tag)) do consider(target) end
    end
    return out
end

function Perception:last_known(target)
    if not alive(target) then return nil end
    local record = self.memory:get(target)
    if record == nil then return nil end
    if time.elapsed - record.at > memory_of(self.sight) then
        self.memory:set(target, nil)
        return nil
    end
    return place_of(record)
end

function Perception:heard()
    local out = {}
    local memory = memory_of(self.hearing)
    local i = 1
    while i <= #self.noises do
        local noise = self.noises[i]
        if time.elapsed - noise.at > memory then
            table.remove(self.noises, i)
        else
            out[#out + 1] = { position = place_of(noise), loudness = noise.loudness }
            i = i + 1
        end
    end
    return out
end

function Perception:forget(target)
    if target == nil then
        self.memory = per_object()
        self.noises = {}
    else
        self.memory:set(target, nil)
    end
end

local SIGHT_KEYS = { range = true, fov_deg = true, layers = true, memory = true, targets = true, tag = true }
local HEARING_KEYS = { range = true, memory = true }
local PERCEPTION_KEYS = { sight = true, hearing = true }

function ai.perceive(obj, spec)
    if not alive(obj) then error("ai.perceive: expected an object that exists", 2) end
    spec = spec or {}
    keys(spec, PERCEPTION_KEYS, "ai.perceive")
    local sight, hearing
    if spec.sight ~= nil then
        keys(spec.sight, SIGHT_KEYS, "ai.perceive: sight")
        sight = {
            range = optional(spec.sight.range, SIGHT_RANGE, "ai.perceive: sight.range"),
            fov_deg = optional(spec.sight.fov_deg, SIGHT_FOV, "ai.perceive: sight.fov_deg"),
            layers = spec.sight.layers,
            memory = optional(spec.sight.memory, PERCEPTION_MEMORY, "ai.perceive: sight.memory"),
            targets = spec.sight.targets,
            tag = spec.sight.tag or PERCEIVABLE_TAG,
        }
        if sight.range < 0 then error("ai.perceive: sight.range must be 0 or more", 2) end
        if sight.fov_deg < 0 or sight.fov_deg > FULL_CIRCLE_DEG then error("ai.perceive: sight.fov_deg must be 0 .. 360", 2) end
        if sight.memory < 0 then error("ai.perceive: sight.memory must be 0 or more", 2) end
        if sight.targets ~= nil then
            if type(sight.targets) ~= "table" then error("ai.perceive: sight.targets must be a list of objects", 2) end
            for _, target in ipairs(sight.targets) do
                if type(target) ~= "userdata" then error("ai.perceive: sight.targets must contain objects", 2) end
            end
        end
        if type(sight.tag) ~= "string" then error("ai.perceive: sight.tag must be a string", 2) end
    end
    if spec.hearing ~= nil then
        keys(spec.hearing, HEARING_KEYS, "ai.perceive: hearing")
        hearing = {
            range = optional(spec.hearing.range, HEARING_RANGE, "ai.perceive: hearing.range"),
            memory = optional(spec.hearing.memory, PERCEPTION_MEMORY, "ai.perceive: hearing.memory"),
        }
        if hearing.range < 0 then error("ai.perceive: hearing.range must be 0 or more", 2) end
        if hearing.memory < 0 then error("ai.perceive: hearing.memory must be 0 or more", 2) end
    end
    local handle = setmetatable({ obj = obj, sight = sight, hearing = hearing, memory = per_object(), noises = {} }, Perception)
    perceptions[handle] = true
    return handle
end

function ai.noise(position, loudness)
    if typeof(position) ~= "vector" then error("ai.noise: expected a position vector", 2) end
    loudness = loudness or NOISE_LOUDNESS
    positive(loudness, "ai.noise: loudness")
    local heard = 0
    for perception in pairs(perceptions) do
        if alive(perception.obj) then
            local hearing = perception.hearing
            if hearing ~= nil and distance(perception.obj:world_position(), position) <= hearing.range * loudness then
                perception.noises[#perception.noises + 1] = { position = position, origin = origin_now(), loudness = loudness, at = time.elapsed }
                heard = heard + 1
            end
        else
            perceptions[perception] = nil
        end
    end
    return heard
end

-- ---------------------------------------------------------------- steering

local move_states = per_object()
local patrol_states = per_object()

-- Nav routes are walked on the ground plane: a goal 0.9 m above the feet is still "here".
local function ground_distance(a, b)
    local dx, dz = a.x - b.x, a.z - b.z
    return math.sqrt(dx * dx + dz * dz)
end

local function arrival_speed(remaining, speed)
    if remaining >= SLOW_RADIUS then return speed end
    local fraction = math.max(SLOW_MIN_FRACTION, remaining / SLOW_RADIUS)
    return speed * fraction
end

function ai.move_to(obj, point, speed)
    if not alive(obj) then return false end
    speed = speed or MOVE_SPEED
    positive(speed, "ai.move_to: speed")
    local goal = as_point(point, "ai.move_to: point")
    local here = obj:world_position()
    local remaining = flat_distance(here, goal)
    local state = move_states:get(obj)
    if remaining <= ARRIVE_RADIUS then
        if state ~= nil then
            nav.stop(obj)
            move_states:set(obj, nil)
        end
        return true
    end
    local want = arrival_speed(remaining, speed)
    local moved = state == nil or distance(state.target, goal) > REPATH_DISTANCE
    local changed = state ~= nil and math.abs(state.speed - want) >= speed * SPEED_STEP
    if moved or changed or not nav.walking(obj) then
        local ok = nav.go(obj, goal, { speed = want, stop = ARRIVE_RADIUS })
        if not ok then
            move_states:set(obj, nil)
            return false
        end
        move_states:set(obj, { target = goal, speed = want })
    end
    return true
end

local function turn_flat(dir, degrees)
    local angle = math.rad(degrees)
    local c, s = math.cos(angle), math.sin(angle)
    return vec3(dir.x * c + dir.z * s, 0, -dir.x * s + dir.z * c)
end

function ai.flee(obj, from, speed, distance_ahead)
    if not alive(obj) then return false end
    speed = speed or MOVE_SPEED
    positive(speed, "ai.flee: speed")
    distance_ahead = distance_ahead or FLEE_DISTANCE
    positive(distance_ahead, "ai.flee: distance")
    local here = obj:world_position()
    local away = here - as_point(from, "ai.flee: from")
    away = vec3(away.x, 0, away.z)
    if length(away) < MIN_OFFSET then away = vec3(0, 0, 1) end
    away = normalize(away)
    for _, angle in ipairs(FLEE_ANGLES) do
        local goal = nav.nearest(here + turn_flat(away, angle) * distance_ahead, FLEE_SEARCH)
        if goal ~= nil and ai.move_to(obj, goal, speed) then return true end
    end
    return false
end

function ai.patrol(obj, points, speed)
    if not alive(obj) then return nil end
    if type(points) ~= "table" then error("ai.patrol: expected a list of points", 2) end
    if #points == 0 then return nil end
    speed = speed or MOVE_SPEED
    positive(speed, "ai.patrol: speed")
    local state = patrol_states:get(obj)
    if state == nil or state.points ~= points then
        state = { points = points, index = 1 }
        patrol_states:set(obj, state)
    end
    for _ = 1, #points do
        if state.index > #points then state.index = 1 end
        local point = as_point(points[state.index], "ai.patrol: point")
        if flat_distance(obj:world_position(), point) <= ARRIVE_RADIUS then
            state.index = state.index % #points + 1
            point = as_point(points[state.index], "ai.patrol: point")
        end
        if ai.move_to(obj, point, speed) then return point end
        state.index = state.index % #points + 1
    end
    return nil
end

function ai.separate(objects, opts)
    if type(objects) ~= "table" then error("ai.separate: expected a list of objects", 2) end
    opts = opts or {}
    keys(opts, { radius = true, strength = true }, "ai.separate")
    local radius = opts.radius or SEPARATION_RADIUS
    local strength = opts.strength or SEPARATION_STRENGTH
    positive(radius, "ai.separate: radius")
    non_negative(strength, "ai.separate: strength")
    local dt = time.dt
    for i, obj in ipairs(objects) do
        if alive(obj) then
            local here = obj:world_position()
            local push = vec3(0, 0, 0)
            for j, other in ipairs(objects) do
                if i ~= j and alive(other) then
                    local off = here - other:world_position()
                    local d = length(off)
                    if d > MIN_OFFSET and d < radius then
                        push += normalize(off) * (1 - d / radius)
                    end
                end
            end
            local amount = length(push)
            if amount > MIN_PUSH then
                local delta = push * (strength * dt)
                local body = obj.body
                if body == "kinematic" then
                    obj:move(delta)
                elseif body == "dynamic" then
                    obj:impulse(delta)
                else
                    obj.position += delta
                end
            end
        end
    end
end

return ai
"#;

pub(crate) fn install(lua: &Lua) -> LuaResult<()> {
    // A generation is given out once in a run, so it names one object that ever lived.
    let object_key = lua.create_function(|_, v: Value| {
        Ok(match v {
            Value::UserData(ud) => ud.borrow::<Obj>().ok().map(|o| o.0.generation()),
            _ => None,
        })
    })?;
    let table: mlua::Table = lua.load(PRELUDE).set_name("=spark.ai").call(object_key)?;
    lua.globals().set("ai", table)
}
