"""The busy test app in two ways at the same moment: memory, stops of all threads, and waits of the thread with sound.

usage: steady.py APK IMAGE SECONDS OUT NAME=PROGRAM[+sound] NAME=PROGRAM[+sound]
Beside them runs another program that draws a picture each 16 ms, on the same processors. It tells how late it was.
It runs calm, then with three busy processes for each processor, and where the system allows it with 6 and 16 on the two processors
of each app. `+sound` starts the app as one that somebody hears. Use it only where no loudspeaker is. Needs psutil.
"""
import os, pathlib, re, shutil, subprocess, sys, time

import psutil

apk, image, seconds, out = sys.argv[1], sys.argv[2], int(sys.argv[3]), pathlib.Path(sys.argv[4]).resolve()
ways = [(name, program.removesuffix("+sound"), program.endswith("+sound")) for name, _, program in (w.partition("=") for w in sys.argv[5:])]


PICTURES = '''
import sys, time
late, at = [], time.perf_counter()
end = at + float(sys.argv[1])
while time.perf_counter() < end:
    at += 0.016
    time.sleep(max(0, at - time.perf_counter()))
    now = time.perf_counter()
    late.append(now - at)
    for _ in range(20000): pass
    at = max(at, now - 0.016)
late.sort()
print(f"p50 {late[len(late) // 2] * 1000:.1f} p99 {late[int(len(late) * .99)] * 1000:.1f} most {late[-1] * 1000:.1f} ms, {len(late)} pictures")
'''


def family(process):
    try:
        return [process, *process.children(recursive=True)]
    except psutil.Error:
        return []


def own_memory(processes):
    most = 0
    for p in processes:
        try:
            # On macOS the other number takes minutes, because the heap reserves much address space.
            most = max(most, p.memory_info().rss if sys.platform == "darwin" else p.memory_full_info().uss)
        except psutil.Error:
            pass
    return most >> 20


def part(values, share):
    return sorted(values)[min(len(values) - 1, int(len(values) * share))] / 1000 if values else 0


def report(name, folder, seen):
    files = [f for f in folder.glob("heap-trace-*.txt")]
    text = max((f.read_text(errors="replace") for f in files), key=len, default="")
    stops = [int(m[1]) for m in re.finditer(r"PAUSE (\d+) us", text)]
    after = [int(m[1]) for m in re.finditer(r"went on after (\d+) us", text)]
    waits = [int(m[1]) for m in re.finditer(r"WAIT collection (\d+) us, thread track", text)]
    later = seen[len(seen) // 4 :] or [0]
    print(
        f"{name:6} {'resident' if sys.platform == 'darwin' else 'own'} memory {sum(later) // len(later)} MB, most {max(seen or [0])}; {len(stops)} stops, p99 {part(stops, 0.99):.1f} ms, "
        f"longest {part(stops, 1):.1f}; the collector itself went on after p99 {part(after, 0.99):.1f}, longest {part(after, 1):.1f}; thread with sound: {len(waits)} waits over 5 ms for a collection, longest {part(waits, 1):.1f} ms",
        flush=True,
    )
    print(f"       stops with helpers: {text.count('[with helpers]')}")
    parts = {}
    for part_name, ms in re.findall(r" ([a-z ]+) (\d+) ms,", " ".join(re.findall(r"parts:(.*)", text))):
        parts.setdefault(part_name.strip(), []).append(int(ms))
    for part_name, all_ms in sorted(parts.items(), key=lambda x: -sum(x[1])):
        print(f"       in stops, over 5 ms until `{part_name}`: {len(all_ms)} times, {sum(all_ms)} ms together, longest {max(all_ms)} ms")
    for line in re.findall(r"WAIT .*thread track.*", text)[-4:]:
        print("      ", line)


def run(load, time_limit, tells=True, cores=None):
    """With `cores`, each program has two processors of its own, and shares them with so many busy processes."""
    count = load * 2 if cores else load
    busy = [psutil.Popen([sys.executable, "-c", "while True: pass"]) for _ in range(count)]
    for i, b in enumerate(busy if cores else []):
        b.cpu_affinity(cores[i % 2])
    runs = []
    for i, (name, program, sound) in enumerate(ways):
        folder = out / f"{name}-{load}{'-pair' if cores else ''}"
        shutil.rmtree(folder, ignore_errors=True)
        (folder / "tmp").mkdir(parents=True)
        env = dict(os.environ, TMPDIR=str(folder / "tmp"), TEMP=str(folder / "tmp"), TMP=str(folder / "tmp"))
        own_image = out / f"image-{name}"
        if not own_image.exists():
            # Two programs would replace the start image of each other.
            shutil.copytree(image, own_image, ignore=shutil.ignore_patterns("start"))
        words = [program, "--data", out / f"data-{name}", "--image", own_image, "run", "--offline", "--headless", "--log", "info"]
        words += ["--sound"] if sound else []
        words += ["--activity", "com.bareapk.steady.Endless", apk]
        log = open(folder / "log.txt", "w")
        process = psutil.Popen([str(w) for w in words], env=env, stdout=log, stderr=log)
        if cores:
            process.cpu_affinity(cores[i])
        runs.append((name, process, folder / "tmp", []))
    pictures = []
    for i in range(len(ways) if cores else 1):
        other = psutil.Popen([sys.executable, "-c", PICTURES, str(time_limit - 3)], stdout=subprocess.PIPE, text=True)
        if cores:
            other.cpu_affinity(cores[i])
        pictures.append(other)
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
    where = f"on the two processors {cores} of each program" if cores else f"on {psutil.cpu_count()} processors"
    print(f"## {time_limit} s, {load} busy processes {where}")
    for i, other in enumerate(pictures):
        beside = f"beside {ways[i][0]}" if cores else "beside both"
        print(f"another program {beside} was late by {other.communicate()[0].strip()}")
    for name, _, folder, seen in runs:
        report(name, folder, seen)
        log = (folder.parent / "log.txt").read_text(errors="replace")
        if "machine code true" not in log:
            print("   THE APP DID NOT START:", log[-1500:])


out.mkdir(parents=True, exist_ok=True)
run(0, 20, tells=False)  # Each program makes its start image.
if not os.environ.get("ONLY_PAIRS"):
    run(0, seconds)
    run(3 * (psutil.cpu_count() or 2), seconds)
# macOS lets nobody choose the processors.
if hasattr(psutil.Process, "cpu_affinity"):
    last = psutil.cpu_count() or 4
    pairs = ([last - 4, last - 3], [last - 2, last - 1])
    for load in (6, 16):
        run(load, seconds, cores=pairs)
        run(load, seconds, cores=pairs[::-1])
