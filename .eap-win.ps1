$env:CARGO_TARGET_DIR="C:/Users/user/.cargo-targets/bareapk-memfix"
cargo test -p bareapk-mem --no-run 2>&1 | Select-Object -Last 2
$exe = (Get-ChildItem C:/Users/user/.cargo-targets/bareapk-memfix/debug -Recurse -Filter "bareapk_mem-*.exe" | Sort-Object LastWriteTime | Select-Object -Last 1).FullName
$bad = 0; $t = Get-Date
1..40 | ForEach-Object { $o = & $exe 2>&1; if ($LASTEXITCODE -ne 0) { $bad++; $o | Select-String "panicked|HeapUse|left|right" | Select-Object -First 4 } }
"$bad of 40 runs failed, " + [int]((Get-Date) - $t).TotalSeconds + " s"
