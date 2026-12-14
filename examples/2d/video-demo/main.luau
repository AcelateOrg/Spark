-- A `.spv` clip on an unlit quad: the engine decodes it in pure Rust and the texture follows playback.
-- `assets/clip.spv` is 64x36, 12 fps, one second, with a one-second 440 Hz soundtrack.
-- Space: play/pause, arrow keys: step one frame, L: loop, R: restart. Esc quits.
clip = false
last_event = ""

function start()
    sun(vec3(-0.4, -1, 0.2), "white", 1.1)
    ambient("white", 0.15)
    sky(true)

    -- The first frame is ready when load returns; autoplay starts the clock and the soundtrack.
    clip = Video.load("assets/clip.spv", { autoplay = true, volume = 0.4 })
    spawn(Mesh.quad(16, 9), Material.texture(clip.texture):with_unlit(true), { position = vec3(0, 0, 0) })

    camera.position = vec3(0, 0, 16)
    camera:look_at(vec3(0, 0, 0))

    on("video_ended", function(video)
        last_event = string.format("video_ended at %.2f s", video.time)
    end)
end

function update()
    if input.pressed("space") then
        if clip.playing then
            clip:pause()
        else
            clip:play()
        end
    end
    if input.pressed("left") then
        clip:seek(math.max(0, clip.time - 1 / clip.fps))
    end
    if input.pressed("right") then
        clip:seek(clip.time + 1 / clip.fps)
    end
    if input.pressed("l") then
        clip:set_looping(not clip.looping)
    end
    if input.pressed("r") then
        clip:seek(0)
        clip:play()
    end
end

function render()
    local state = if clip.ended then "ended" elseif clip.playing then "playing" else "paused"
    draw.text(
        string.format("%s   %.2f / %.2f s   frame %d", state, clip.time, clip.duration, clip.frame),
        16,
        16,
        { size = 20, shadow = true }
    )
    draw.text("space play/pause   arrows step   L loop   R restart", 16, 44, { size = 16, shadow = true })
    if last_event ~= "" then
        draw.text(last_event, 16, 68, { size = 16, shadow = true })
    end
end
