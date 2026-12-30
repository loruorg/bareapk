//! Scenes of version 3.2 with known pictures: shaders between the vertices and the pixels.

mod common;

use common::words::*;
use common::{App, BLACK, GREEN, RED as R, everywhere};

const GEOMETRY_SHADER: u32 = 0x8dd9;
const TESS_EVALUATION_SHADER: u32 = 0x8e87;
const TESS_CONTROL_SHADER: u32 = 0x8e88;
const PATCHES: u32 = 0xe;
const LINES_ADJACENCY: u32 = 0xa;
const PATCH_VERTICES: u32 = 0x8e72;
const HEAD: &str = "#version 320 es\nprecision highp float;\n";

fn program(app: &mut App, shaders: &[(u32, &str)]) -> u32 {
    let program = gl!(app, glCreateProgram()) as u32;
    for (kind, text) in shaders {
        let shader = app.shader(*kind, &format!("{HEAD}{text}"));
        gl!(app, glAttachShader(program, shader));
    }
    app.link(program);
    program
}

#[test]
fn a_geometry_shader_makes_squares_from_points() {
    everywhere(32, |app| {
        let vertex = "in vec3 at; out Data { vec2 color; flat int number; } data;\n\
            void main() { data.color = vec2(at.z, 1.0 - at.z); data.number = gl_VertexID; gl_Position = vec4(at.xy, 0, 1); }";
        // Two runs for each point: the second one makes a small triangle at the left border.
        let geometry = "layout(points, invocations = 2) in; layout(triangle_strip, max_vertices = 7) out;\n\
            in Data { vec2 color; flat int number; } data[]; out vec4 color; uniform float size;\n\
            void corner(float x, float y) { color = vec4(data[0].color, float(data[0].number == gl_PrimitiveIDIn), 1);\n\
              gl_Position = gl_in[0].gl_Position + vec4(x, y, 0, 0); EmitVertex(); }\n\
            void main() {\n\
              if (gl_InvocationID == 0) { corner(-size, -size); corner(size, -size); corner(-size, size); corner(size, size); }\n\
              else { gl_Position = vec4(-1, -1, 0, 1); color = vec4(1); EmitVertex(); EndPrimitive();\n\
                for (int i = 0; i < 3; i++) { gl_Position = vec4(-1.0 + float(i & 1) * 0.25, -1.0 + float(i >> 1) * 0.25, 0, 1);\n\
                  color = vec4(1, 1, 1, 1); EmitVertex(); } }\n\
            }";
        let fragment = "in vec4 color; out vec4 result; void main() { result = color; }";
        let p = program(
            app,
            &[(VERTEX_SHADER, vertex), (GEOMETRY_SHADER, geometry), (FRAGMENT_SHADER, fragment)],
        );
        let (at, size) = (app.attribute(p, "at"), app.uniform(p, "size"));
        gl!(app, glUniform1f(size, 0.25f32));
        app.floats(at, 3, &[-0.5, 0.5, 1.0, 0.5, 0.5, 0.0]);
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glDrawArrays(POINTS, 0, 2));
        app.check();
        app.expect(16, 36, [255, 0, 255, 255]);
        app.expect(48, 36, [0, 255, 255, 255]);
        app.expect(10, 31, [255, 0, 255, 255]);
        app.expect(6, 36, BLACK);
        app.expect(16, 28, BLACK);
        app.expect(1, 1, common::WHITE);
        app.expect(8, 6, BLACK);
    });
}

#[test]
fn a_geometry_shader_sees_neighbours() {
    everywhere(32, |app| {
        let vertex = "in vec2 at; void main() { gl_Position = vec4(at, 0, 1); }";
        // The line goes between the neighbours.
        let geometry = "layout(lines_adjacency) in; layout(line_strip, max_vertices = 2) out;\n\
            void main() { gl_Position = gl_in[0].gl_Position; EmitVertex(); gl_Position = gl_in[3].gl_Position; EmitVertex(); }";
        let fragment = "out vec4 result; void main() { result = vec4(0, 1, 0, 1); }";
        let list = [-1.0f32, 0.02, 0.0, 0.9, 0.0, 0.9, 1.0, 0.02];
        for with in [true, false] {
            let mut all = vec![(VERTEX_SHADER, vertex), (FRAGMENT_SHADER, fragment)];
            if with {
                all.push((GEOMETRY_SHADER, geometry));
            }
            let p = program(app, &all);
            let at = app.attribute(p, "at");
            app.floats(at, 2, &list);
            app.clear([0.0, 0.0, 0.0, 1.0]);
            gl!(app, glDrawArrays(LINES_ADJACENCY, 0, 4));
            app.check();
            app.expect(20, 24, if with { GREEN } else { BLACK });
        }
    });
}

#[test]
fn a_patch_becomes_a_surface() {
    everywhere(32, |app| {
        let vertex = "in vec2 at; out vec2 place; void main() { place = at; gl_Position = vec4(at, 0, 1); }";
        // The corners wait for each other, and the third one gives what the others have made.
        let control = "layout(vertices = 4) out; in vec2 place[]; out vec2 moved[]; patch out vec4 color; uniform float level;\n\
            void main() {\n\
              moved[gl_InvocationID] = place[gl_InvocationID] * 0.5; gl_out[gl_InvocationID].gl_Position = gl_in[gl_InvocationID].gl_Position;\n\
              barrier();\n\
              if (gl_InvocationID == 2) { color = vec4(moved[1].x * 2.0, moved[0].x + 0.5, 0, float(gl_PatchVerticesIn) / 4.0); }\n\
              for (int i = 0; i < 4; i++) gl_TessLevelOuter[i] = level;\n\
              gl_TessLevelInner[0] = level; gl_TessLevelInner[1] = level + 1.0;\n\
            }";
        let evaluation = "layout(quads, fractional_odd_spacing, ccw) in; in vec2 moved[]; patch in vec4 color; out vec4 mixed;\n\
            void main() {\n\
              vec2 low = mix(moved[0], moved[1], gl_TessCoord.x), high = mix(moved[2], moved[3], gl_TessCoord.x);\n\
              gl_Position = vec4(mix(low, high, gl_TessCoord.y), 0, gl_in[0].gl_Position.w); mixed = color * vec4(1, 1, 1, 1) + vec4(0, 0, gl_TessCoord.x, 0);\n\
            }";
        let fragment = "in vec4 mixed; out vec4 result; void main() { result = mixed; }";
        let p = program(
            app,
            &[
                (VERTEX_SHADER, vertex),
                (TESS_CONTROL_SHADER, control),
                (TESS_EVALUATION_SHADER, evaluation),
                (FRAGMENT_SHADER, fragment),
            ],
        );
        let (at, level) = (app.attribute(p, "at"), app.uniform(p, "level"));
        app.floats(at, 2, &[-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0]);
        gl!(app, glPatchParameteri(PATCH_VERTICES, 4));
        gl!(app, glEnable(CULL_FACE));
        for size in [1.0f32, 3.4, 8.0] {
            gl!(app, glUniform1f(level, size));
            app.clear([0.0, 0.0, 0.0, 1.0]);
            gl!(app, glDrawArrays(PATCHES, 0, 4));
            app.check();
            app.expect(17, 13, [255, 0, 12, 255]);
            app.expect(46, 34, [255, 0, 243, 255]);
            app.expect(32, 24, [255, 0, 129, 255]);
            for (x, y) in [(15, 24), (48, 24), (32, 11), (32, 36)] {
                app.expect(x, y, BLACK);
            }
        }
        // Without a level nothing is left.
        gl!(app, glUniform1f(level, 0.0f32));
        app.clear([1.0, 0.0, 0.0, 1.0]);
        gl!(app, glDrawArrays(PATCHES, 0, 4));
        app.expect(32, 24, R);
    });
}
