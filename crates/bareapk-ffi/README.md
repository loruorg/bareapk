# bareapk-ffi

C interface of [BareAPK](https://bareapk.com), which runs Android apps as normal programs on macOS, Windows and Linux.

`include/bareapk.h` describes each function. Build the library with `cargo build --release -p bareapk-ffi` and link
`bareapk_ffi`. Apps run in the `bareapk` program, so it must be on the `PATH` or named in the options.

```c
bareapk_app *app = bareapk_start("{\"apk\": \"notes.apk\"}");
if (!app) { fprintf(stderr, "%s\n", bareapk_error()); return 1; }
bareapk_text_free(bareapk_act(app, "tap", "{\"selector\": \"text=New note\"}"));
bareapk_app_free(app);
```

Packages for Python, JavaScript, Go, Java, .NET and Ruby are in
[`bindings/`](https://github.com/loruorg/bareapk/tree/main/bindings).
