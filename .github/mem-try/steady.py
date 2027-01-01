"""The busy test app with the old and the new program at the same moment: memory, stops of all threads, and waits of the thread with sound.

usage: steady.py OLD NEW APK IMAGE SECONDS OUT      It runs calm, and then with three busy processes for each processor. Nobody hears the sound. Needs psutil.
"""
import os, pathlib, re, shutil, subprocess, sys, time

import psutil

old, new, apk, image, seconds, out = (*sys.argv[1:5], int(sys.argv[5]), pathlib.Path(sys.argv[6]).resolve())


def family(process):
    try:
        return [process, *process.children(recursive=True)]
    except psutil.Error:
        return []


def own_memory(processes):
    most = 0
    for p in processes:
        try:
            most = max(most, p.memory_full_info().uss)
        except psutil.Error:
            pass
    return most >> 20


def part(values, share):
    return sorted(values)[min(len(values) - 1, int(len(values) * share))] / 1000 if values else 0


def report(name, folder, seen):
    files = [f for f in folder.glob("heap-trace-*.txt")]
    text = max((f.read_text(errors="replace") for f in files), key=len, default="")
    stops = [int(m[1]) for m in re.finditer(r"PAUSE (\d+) us", text)]
    waits = [int(m[1]) for m in re.finditer(r"WAIT collection (\d+) us, thread track", text)]
    later = seen[len(seen) // 4 :] or [0]
    print(
        f"{name:4} own memory {sum(later) // len(later)} MB, most {max(seen or [0])}; {len(stops)} stops, p99 {part(stops, 0.99):.1f} ms, "
        f"longest {part(stops, 1):.1f}; thread with sound: {len(waits)} waits over 5 ms for a collection, longest {part(waits, 1):.1f} ms",
        flush=True,
    )
    for line in re.findall(r"WAIT .*thread track.*", text)[-4:]:
        print("      ", line)


def run(load, time_limit, tells=True):
    busy = [subprocess.Popen([sys.executable, "-c", "while True: pass"]) for _ in range(load)]
    runs = []
    for name, program in (("old", old), ("new", new)):
        folder = out / f"{name}-{load}"
        shutil.rmtree(folder, ignore_errors=True)
        (folder / "tmp").mkdir(parents=True)
        env = dict(os.environ, TMPDIR=str(folder / "tmp"), TEMP=str(folder / "tmp"), TMP=str(folder / "tmp"))
        own_image = out / f"image-{name}"
        if not own_image.exists():
            # Two programs would replace the start image of each other.
            shutil.copytree(image, own_image, ignore=shutil.ignore_patterns("start"))
        words = [program, "--data", out / f"data-{name}", "--image", own_image, "run", "--offline", "--headless", "--log", "info"]
        words += ["--activity", "com.bareapk.steady.Endless", apk]
        log = open(folder / "log.txt", "w")
        runs.append((name, psutil.Popen([str(w) for w in words], env=env, stdout=log, stderr=log), folder / "tmp", []))
    end = time.time() + time_limit
    while time.time() < end:
        time.sleep(1)
        for _, process, _, seen in runs:
            seen.append(own_memory(family(process)))
    for _, process, _, _ in runs:
        for p in reversed(family(process)):
            try:
                p.kill()
            except psutil.Error:
                pass
    for b in busy:
        b.kill()
    time.sleep(2)
    if not tells:
        return
    print(f"## {time_limit} s, {load} busy processes, {psutil.cpu_count()} processors")
    for name, _, folder, seen in runs:
        report(name, folder, seen)
        log = (folder.parent / "log.txt").read_text(errors="replace")
        if "machine code true" not in log:
            print("   THE APP DID NOT START:", log[-1500:])


out.mkdir(parents=True, exist_ok=True)
run(0, 20, tells=False)  # Each program makes its start image.
run(0, seconds)
run(3 * (psutil.cpu_count() or 2), seconds)
