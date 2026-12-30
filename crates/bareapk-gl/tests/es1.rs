//! Scenes of version 1.1 with known pictures.

mod common;

use common::words::*;
use common::{App, BLACK, BLUE, GREEN, RED as R, everywhere};

const VERTEX_ARRAY: u32 = 0x8074;
const COLOR_ARRAY: u32 = 0x8076;
const TEXTURE_COORD_ARRAY: u32 = 0x8078;
const MODELVIEW: u32 = 0x1700;
const PROJECTION: u32 = 0x1701;
const SQUARE: [f32; 8] = [0.0, 0.0, 10.0, 0.0, 0.0, 10.0, 10.0, 10.0];

fn start(app: &mut App) {
    app.clear([0.0, 0.0, 0.0, 1.0]);
    gl!(app, glMatrixMode(PROJECTION));
    gl!(app, glLoadIdentity());
    gl!(app, glOrthof(0.0f32, 64.0f32, 0.0f32, 48.0f32, -1.0f32, 1.0f32));
    gl!(app, glMatrixMode(MODELVIEW));
    gl!(app, glEnableClientState(VERTEX_ARRAY));
    gl!(app, glVertexPointer(2, FLOAT, 0, &SQUARE));
}

#[test]
fn matrices_and_colors() {
    everywhere(11, |app| {
        start(app);
        gl!(app, glColor4f(1.0f32, 0.0f32, 0.0f32, 1.0f32));
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        gl!(app, glPushMatrix());
        gl!(app, glTranslatex(20 << 16, 10 << 16, 0));
        gl!(app, glScalef(2.0f32, 1.0f32, 1.0f32));
        gl!(app, glColor4ub(0, 255, 0, 255));
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        gl!(app, glPopMatrix());
        app.expect(5, 5, R);
        app.expect(11, 5, BLACK);
        app.expect(39, 15, GREEN);
        app.expect(39, 9, BLACK);
        // A color for each corner wins.
        gl!(app, glEnableClientState(COLOR_ARRAY));
        let colors = [BLUE; 4].concat();
        gl!(app, glColorPointer(4, UNSIGNED_BYTE, 0, &colors[..]));
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        app.expect(5, 5, BLUE);
    });
}

#[test]
fn textures_join_the_color() {
    everywhere(11, |app| {
        start(app);
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        gl!(app, glTexParameterf(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST as f32));
        gl!(app, glTexParameterf(TEXTURE_2D, TEXTURE_MAG_FILTER, NEAREST as f32));
        let two = [[255u8, 255, 255, 255], [100, 100, 100, 255]].concat();
        gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 2, 1, 0, RGBA, UNSIGNED_BYTE, &two[..]));
        gl!(app, glEnable(TEXTURE_2D));
        gl!(app, glEnableClientState(TEXTURE_COORD_ARRAY));
        let places = [0i16, 0, 1, 0, 0, 1, 1, 1];
        gl!(app, glTexCoordPointer(2, SHORT, 0, &places));
        gl!(app, glColor4f(1.0f32, 0.0f32, 0.5f32, 1.0f32));
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        app.expect(2, 5, [255, 0, 128, 255]);
        app.expect(8, 5, [100, 0, 50, 255]);
        gl!(app, glTexEnvf(0x2300, 0x2200, REPLACE as f32));
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        app.expect(8, 5, [100, 100, 100, 255]);
        // A rectangle of the window, with a part of the texture.
        gl!(app, glTexParameteriv(TEXTURE_2D, 0x8b9d, &[1i32, 0, 1, 1]));
        gl!(app, glDrawTexfOES(30.0f32, 30.0f32, 0.0f32, 4.0f32, 4.0f32));
        app.expect(31, 31, [100, 100, 100, 255]);
        app.expect(35, 31, BLACK);
    });
}

#[test]
fn light_fog_and_the_alpha_test() {
    everywhere(11, |app| {
        start(app);
        gl!(app, glEnable(0xb50));
        gl!(app, glEnable(0x4000));
        gl!(app, glLightfv(0x4000, 0x1203, &[0.0f32, 0.0, 1.0, 0.0]));
        gl!(app, glLightModelfv(0xb53, &[0.0f32, 0.0, 0.0, 1.0]));
        gl!(app, glMaterialfv(0x408, 0x1602, &[0.5f32, 0.25, 1.0, 1.0]));
        gl!(app, glNormal3f(0.0f32, 0.0f32, 1.0f32));
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        app.expect(5, 5, [128, 64, 255, 255]);
        gl!(app, glDisable(0xb50));
        // Fog that hides everything.
        gl!(app, glEnable(0xb60));
        gl!(app, glFogx(0xb65, LINEAR));
        gl!(app, glFogf(0xb63, -2.0f32));
        gl!(app, glFogf(0xb64, -1.0f32));
        gl!(app, glFogfv(0xb66, &[0.0f32, 1.0, 0.0, 1.0]));
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        app.expect(5, 5, GREEN);
        gl!(app, glDisable(0xb60));
        gl!(app, glEnable(0xbc0));
        gl!(app, glAlphaFunc(0x204, 0.5f32));
        gl!(app, glColor4f(1.0f32, 0.0f32, 0.0f32, 0.4f32));
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        app.expect(5, 5, GREEN);
        gl!(app, glColor4f(1.0f32, 0.0f32, 0.0f32, 0.6f32));
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        app.expect(5, 5, [255, 0, 0, 153]);
    });
}
