// A painted dusk. This is a vertical sheet behind the islands. Use the same
// horizon at every height, but drift the layers at different speeds in flight.
fn ridge(x: f32) -> f32 {
    return 0.045*sin(x*9.0) + 0.023*sin(x*19.0 + 1.7) + 0.011*cos(x*41.0);
}

fn fragment(f: Fragment) -> vec4<f32> {
    let v = f.world_pos - frame.camera_pos.xyz;
    let p = v.xy / max(-v.z, 0.01);
    let t = frame.time.x;
    let drift = frame.camera_pos.x * 0.003;
    let blush = vec3f(1.0, 0.42, 0.22);
    let violet = vec3f(0.23, 0.095, 0.32);
    let twilight = vec3f(0.026, 0.023, 0.116);
    let edge = mix(blush, violet, smoothstep(0.03, 0.33, p.y));
    var sky = mix(edge, twilight, smoothstep(0.25, 0.56, p.y));

    let stars = (p + vec2f(drift*0.08, 0.0))*vec2f(32.0, 28.0);
    let id = floor(stars);
    let h = fract(sin(dot(id, vec2f(13.13, 57.51))) * 2734.21);
    let star = length(fract(stars) - vec2f(0.18 + 0.64*h, 0.24 + 0.5*fract(h*77.1)));
    sky += (1.0-smoothstep(0.008, 0.061, star))*step(0.73,h)*smoothstep(0.10,0.35,p.y)
        * (0.62 + 0.3*sin(t*1.6 + 17.0*h));

    // The thin amber rim and the pale lunar disc have separate silhouettes.
    let sun = length(p - vec2f(0.39 - drift, 0.184));
    sky += vec3f(0.51, 0.19, 0.035)*exp(-9.0*sun);
    sky = mix(sky, vec3f(1.0,0.66,0.35), 1.0-smoothstep(0.001,0.0026,abs(sun-0.121)));
    sky = mix(sky, vec3f(1.70,1.15,0.59), 1.0-smoothstep(0.102,0.105,sun));

    // Distant paper-cut ridges give way to a rose-coloured cloud inversion.
    let k = p.x + drift;
    let far = 0.025 + ridge(k*1.3);
    let near = -0.035 + ridge(k*1.8-4.1);
    sky = mix(sky, vec3f(0.55,0.215,0.30), 1.0-smoothstep(far,far+0.003,p.y));
    sky = mix(sky, vec3f(0.31,0.139,0.26), 1.0-smoothstep(near,near+0.003,p.y));
    let bank = -0.056 + ridge(1.2*k + t*0.007)*0.46;
    let clouds = mix(vec3f(0.83,0.35,0.38),vec3f(0.105,0.099,0.24),smoothstep(0.0,0.57,-p.y));
    sky = mix(sky,clouds,1.0-smoothstep(bank-0.025,bank,p.y));
    let deck = -0.21 + ridge(k*1.7+t*0.013);
    sky += vec3f(0.10,0.038,0.055)*(1.0-smoothstep(0.0,0.019,abs(p.y-deck)));
    return vec4f(sky,1.0);
}
