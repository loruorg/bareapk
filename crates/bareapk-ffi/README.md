# bareapk-ffi

C interface of [BareAPK](https://bareapk.com), which runs Android apps as normal programs on macOS, Windows and Linux.

`include/bareapk.h` describes each function. Each [release](https://github.com/loruorg/bareapk/releases) has the header and the
library, shared and static, in `bareapk-c-VERSION-TARGET`. Apps run in the `bareapk` program, so it must be on the `PATH` or named
in the options.

A program that links the static library also needs the libraries of the system that `lib/static-libraries.txt` names:

```sh
cc notes.c -Iinclude lib/libbareapk_ffi.a $(cat lib/static-libraries.txt) -o notes
```

To build the library yourself:

```sh
cargo rustc --release -p bareapk-ffi --crate-type cdylib,staticlib
```

```c
bareapk_app *app = bareapk_start("{\"apk\": \"notes.apk\"}");
if (!app) { fprintf(stderr, "%s\n", bareapk_error()); return 1; }
bareapk_text_free(bareapk_act(app, "tap", "{\"selector\": \"text=New note\"}"));
bareapk_app_free(app);
```

Packages for Python, JavaScript, Go, Java, .NET and Ruby are in
[`bindings/`](https://github.com/loruorg/bareapk/tree/main/bindings).
