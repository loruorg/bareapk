# bareapk-mem

The memory of a [BareAPK](https://bareapk.com) session. BareAPK runs Android apps as normal programs on macOS, Windows and
Linux, and many of them can run side by side, so a session must be small.

- An allocator in Rust for the whole process. Threads keep at most a few objects, and pages that are free go back to the
  system after 100 ms.
- The live memory of a process by the code that asked for it, and its mappings by name.
