#version 450

layout(location = 0) in vec2 place;
layout(push_constant) uniform Turn { vec4 color; vec2 side; } turn;
layout(location = 0) out vec4 color;

void main() {
    gl_Position = vec4(place * turn.side, 0.0, 1.0);
    color = turn.color;
}
