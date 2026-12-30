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

`examples/speed.rs` measures how fast each back end makes programs and draws a flat and a solid scene:

```bash
cargo run --profile quick -p bareapk-gl --example speed -- card     # or `soft 1`, with one thread
```

Part of [BareAPK](https://bareapk.com), which runs Android apps as normal programs on macOS, Windows and Linux.
Source: [github.com/loruorg/bareapk](https://github.com/loruorg/bareapk).
