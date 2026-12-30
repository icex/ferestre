#version 460
layout(constant_id = 0) const uint LATE = 0; // a new pipeline while the program runs
layout(location = 0) in vec2 uv;
layout(location = 1) flat in uint which;
layout(location = 0) out vec4 color;
layout(set = 0, binding = 0) uniform sampler2D last;
void main() {
    vec4 before = textureLod(last, uv, float(which % 5));
    color = vec4(fract(before.gbr + vec3(which % 7, which % 11, LATE) * 0.077), 0.6);
}
