#version 460
layout(location = 0) in vec4 place; // a corner, and which triangle
layout(location = 0) out vec2 uv;
layout(location = 1) flat out uint which;
layout(push_constant) uniform P { uint round, seed; };
void main() {
    which = uint(place.w) + gl_InstanceIndex * 977;
    float angle = float((which * 37 + round * 3 + seed) % 628) * 0.01;
    mat2 turn = mat2(cos(angle), sin(angle), -sin(angle), cos(angle));
    vec2 middle = vec2(which * 71 % 200, which * 113 % 200) * 0.01 - 1.0;
    gl_Position = vec4(turn * place.xy * 0.3 + middle, place.z, 1);
    uv = place.xy + 0.5;
}
