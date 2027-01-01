# bareapk-gl

EGL 1.5 and OpenGL ES 1.1 to 3.2 for Android apps in BareAPK. It draws on the processor until an app draws much, and then with
the graphics card of the computer through wgpu (Metal, Direct3D 12, Vulkan). GLSL ES 1.00 to 3.20 becomes `naga` modules.

```rust
use bareapk_gl::egl::{DISPLAY, Egl};

let egl = Egl::new(Box::new(|| Some(std::sync::Arc::new(bareapk_gl::soft::open(Default::default())))));
egl.initialize(DISPLAY).unwrap();
let configs = egl.choose_config(DISPLAY, &[]).unwrap();
let context = egl.create_context(DISPLAY, configs[0], 0, &[(0x3098, 3)]).unwrap();
```

The tests draw scenes on both back ends and compare them with known pictures:

```bash
cargo test -p bareapk-gl
BAREAPK_GL_SOFT_ONLY=1 cargo test -p bareapk-gl     # without the graphics card
BAREAPK_GL=dx12 cargo test -p bareapk-gl            # or vulkan, metal
```

Without the feature `draw`, the crate has no graphics card, no compiler for shaders and no dependency on them. Then `remote` writes
the calls as numbers into memory, and somebody else runs them, such as a page with WebGL 2:

```toml
bareapk-gl = { version = "0.1", default-features = false }
```

The same scenes run there. The first command builds them for a browser, and the second one draws them in Chromium:

```bash
cargo test -p bareapk-gl --no-default-features --target wasm32-wasip1-threads --test es2 --test es3 --no-run
node site/scripts/check-gl.ts target/wasm32-wasip1-threads/debug/build/bareapk-gl/*/out/*.wasm
```

`remote` has version 3.0 without contexts that share objects, without images of EGL and without `SurfaceTexture`. WebGL also refuses
the constant color and its alpha in one blend, wide lines, and queries inside of the frame that asks them.

What does not work yet:

- `glCopyImageSubData` from a compressed format that the card does not have to a plain one.
- `textureGrad` with a level above 0 on a cube that compares depth, on the card.
- Arrays of textures with several samples (`sampler2DMSArray`), on the card.
- A framebuffer whose pictures have different sizes.
- The time of `eglPresentationTimeANDROID` goes to whoever gets the pictures, such as an encoder. A window shows them as
  soon as they are done.
- On some cards a line of width 1 covers more pixels than OpenGL ES says.

`examples/gl_speed.rs` measures how fast each back end makes programs and draws a flat and a solid scene:

```bash
cargo run --profile quick -p bareapk-gl --example gl_speed -- card     # or `soft 1`, with one thread
```

Part of [BareAPK](https://bareapk.com), which runs Android apps as normal programs on macOS, Windows and Linux.
Source: [github.com/loruorg/bareapk](https://github.com/loruorg/bareapk).
