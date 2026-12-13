-- Typed cues share the same clock, ordering and cancellation as ordinary timeline entries.
-- Keep runtime-only data out of the public cue fields. Entries, not reusable cues, own playback.
local playClip = ...
local trackKey = {}
Cutscene = {}

local function seconds(value, what)
    if type(value) ~= "number" or value ~= value or value < 0 or value == math.huge then
        error(what .. " must be finite and non-negative", 3)
    end
    return value
end

local function label(value, what)
    if type(value) ~= "string" or value == "" then error(what .. " must be a nonempty string", 3) end
end

local function options(opts, duration, what)
    if opts ~= nil and type(opts) ~= "table" then error(what .. ": expected an options table", 3) end
    local copy = table.clone(opts or {})
    if duration ~= nil then
        if seconds(duration, what .. ": duration") == 0 then error(what .. ": duration must be positive", 3) end
    elseif copy.loop then
        error(what .. ": looping playback needs a duration", 3)
    end
    return copy
end

local function finiteVector(v)
    return type(v) == "vector" and math.abs(v.x) < math.huge and math.abs(v.y) < math.huge and math.abs(v.z) < math.huge
end

function Cutscene.camera(at, shot, duration)
    seconds(at, "Cutscene.camera: time")
    if duration ~= nil then seconds(duration, "Cutscene.camera: duration") end
    if type(shot) ~= "table" or next(shot) == nil then error("Cutscene.camera: expected a nonempty shot", 2) end
    local goals = {}
    local focus = shot.look_at
    for name, value in shot do
        if name == "look_at" then
            if not finiteVector(value) and (type(value) ~= "userdata" or type(value.exists) ~= "function") then
                error("Cutscene.camera: look_at needs a point or an object", 2)
            end
        elseif name == "position" or name == "rotation" then
            if not finiteVector(value) then error("Cutscene.camera: " .. name .. " needs a finite vector", 2) end
            goals[name] = value
        elseif name == "fov" then
            if type(value) ~= "number" or not (value >= 1 and value <= 179) then error("Cutscene.camera: fov is 1..179", 2) end
            goals.fov = value
        else
            error("Cutscene.camera: unknown shot field '" .. tostring(name) .. "'", 2)
        end
    end
    if focus ~= nil and goals.rotation then error("Cutscene.camera: choose look_at or rotation, not both", 2) end
    return table.freeze({ at = at, duration = duration, target = camera, to = table.freeze(goals),
        [trackKey] = table.freeze({ focus = focus }) })
end

function Cutscene.animation(at, actor, clip, opts, duration)
    seconds(at, "Cutscene.animation: time")
    label(clip, "Cutscene.animation: clip")
    if type(actor) ~= "userdata" or type(actor.exists) ~= "function" then error("Cutscene.animation: expected an actor", 2) end
    local playback = options(opts, duration, "Cutscene.animation")
    if playback.loop == nil then playback.loop = false end
    if playback.restart == nil then playback.restart = true end
    local function open() return playClip(actor, clip, playback) end
    return table.freeze({ at = at, duration = duration, [trackKey] = table.freeze({ open = open }) })
end

function Cutscene.audio(at, path, opts, duration)
    seconds(at, "Cutscene.audio: time")
    label(path, "Cutscene.audio: path")
    local playback = options(opts, duration, "Cutscene.audio")
    local function open()
        local voice = sound.play(path, playback)
        return function(paused)
            if paused == nil then voice:stop()
            elseif paused then voice:pause()
            else voice:resume() end
        end
    end
    return table.freeze({ at = at, duration = duration, [trackKey] = table.freeze({ open = open }) })
end

function Cutscene.event(at, name, ...)
    seconds(at, "Cutscene.event: time")
    label(name, "Cutscene.event: name")
    local args = table.pack(...)
    return table.freeze({ at = at, action = function() emit(name, table.unpack(args, 1, args.n)) end })
end

-- A timeline advances with game time. Equal-time cues keep their input order.
function timeline(cues)
    if type(cues) ~= "table" then error("timeline: expected a list of cues", 2) end
    if #cues > 4096 then error("timeline: at most 4096 cues", 2) end
    local entries, finish = {}, 0
    local count = 0
    for key in cues do
        if type(key) ~= "number" or key % 1 ~= 0 or key < 1 or key > #cues then
            error("timeline: cues must be a consecutive list", 2)
        end
        count += 1
    end
    if count ~= #cues then error("timeline: cues must be a consecutive list", 2) end
    for i, cue in cues do
        if type(cue) ~= "table" then error("timeline: cue " .. i .. " must be a table", 2) end
        for key in cue do
            if key ~= trackKey and key ~= "at" and key ~= "action" and key ~= "target" and key ~= "to" and key ~= "duration" then
                error("timeline: unknown cue field '" .. tostring(key) .. "'", 2)
            end
        end
        local at = if cue.at == nil then 0 else seconds(cue.at, "timeline: cue time")
        local duration = if cue.duration == nil then 0 else seconds(cue.duration, "timeline: duration")
        local track = rawget(cue, trackKey)
        local open = track and track.open
        local action = cue.action
        local target, goals = cue.target, cue.to
        if open then
            if action ~= nil or target ~= nil or goals ~= nil then error("timeline: a media cue cannot also be a property or action", 2) end
        elseif action ~= nil then
            if type(action) ~= "function" or target ~= nil or goals ~= nil or cue.duration ~= nil then
                error("timeline: an action cue only accepts at and action", 2)
            end
        elseif (type(target) ~= "table" and type(target) ~= "userdata") or type(goals) ~= "table" then
            error("timeline: a property cue needs target and to", 2)
        end
        local end_time = at + duration
        if end_time == math.huge then error("timeline: cue end time is too large", 2) end
        local copy = nil
        if goals then
            copy = {}
            for name, value in goals do
                if type(name) ~= "string" then error("timeline: property names must be strings", 2) end
                copy[name] = value
            end
        end
        entries[i] = {
            at = at, duration = duration, finish = end_time, action = action, target = target, goals = copy, index = i,
            open = open, focus = track and track.focus,
        }
        finish = math.max(finish, end_time)
    end
    table.sort(entries, function(a, b) return a.at < b.at or (a.at == b.at and a.index < b.index) end)
    local handle = { active = true, finished = false, paused = false, time = 0, duration = finish }
    local function control(paused)
        for _, cue in entries do
            if cue.control then cue.control(paused) end
        end
    end
    function handle:pause()
        if self.active and not self.paused then self.paused = true control(true) end
    end
    function handle:resume()
        if self.active and self.paused then self.paused = false control(false) end
    end
    function handle:cancel()
        if not self.active then return false end
        self.active = false
        control(nil)
        entries = {}
        return true
    end
    local function step()
        for _, cue in entries do
            if not handle.active or handle.paused or handle.time < cue.at then return end
            if cue.done then continue end
            local ended = handle.time >= cue.finish
            if cue.action then
                cue.done = true
                cue.action()
            elseif cue.open then
                -- A long frame can skip a whole span. Never start a stale sound or clip.
                if ended and cue.duration > 0 then
                    if cue.control then cue.control(nil) end
                    cue.control, cue.done = nil, true
                elseif not cue.control then
                    cue.control = cue.open()
                    -- An unbounded one-shot can outlive a natural finish, but not a cancel.
                    cue.done = cue.duration == 0
                end
            else
                if not cue.from then
                    cue.from = {}
                    for name in cue.goals do cue.from[name] = cue.target[name] end
                end
                local alpha = if ended then 1 else math.clamp((handle.time - cue.at) / cue.duration, 0, 1)
                for name, goal in cue.goals do cue.target[name] = lerp(cue.from[name], goal, alpha) end
                if cue.focus then camera:look_at(cue.focus) end
                cue.done = ended
            end
        end
    end
    task(function()
        while handle.active do
            if not handle.paused then
                local ok, err = pcall(step)
                if not ok then handle:cancel() error(err) end
                if not handle.active then return end
                if not handle.paused and handle.time >= finish then
                    handle.active, handle.finished = false, true
                    entries = {}
                    break
                end
            end
            wait_frames(1)
            if handle.active and not handle.paused then handle.time = math.min(finish, handle.time + time.dt) end
        end
    end)
    return handle
end
