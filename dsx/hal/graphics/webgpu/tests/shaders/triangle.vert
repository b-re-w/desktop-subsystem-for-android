#version 450
layout(location = 0) in vec2 place;
layout(location = 1) in vec4 colour;
layout(push_constant) uniform Told { vec4 tint; } told;
layout(location = 0) out vec4 shade;
void main() {
    shade = colour * told.tint;
    gl_Position = vec4(place, 0.5, 1.0);
}
