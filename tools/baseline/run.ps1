param(
    [int]$Warmup = 30,
    [int]$Frames = 300,
    [int]$ScreenshotWaitMs = 2500,
    [switch]$SkipTests,
    [switch]$SkipBuild,
    [switch]$SkipScreenshots,
    [string]$OutDir = ''
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $repo 'target\baseline'
}
New-Item -ItemType Directory -Force -Path $OutDir, (Join-Path $OutDir 'logs'), (Join-Path $OutDir 'work'), (Join-Path $OutDir 'screenshots') | Out-Null
$out = (Resolve-Path $OutDir).Path

function Set-EnvMap {
    param([hashtable]$Values)
    $saved = @{}
    foreach ($key in $Values.Keys) {
        $saved[$key] = [Environment]::GetEnvironmentVariable($key)
        [Environment]::SetEnvironmentVariable($key, $Values[$key])
    }
    return $saved
}

function Restore-EnvMap {
    param([hashtable]$Saved)
    foreach ($key in $Saved.Keys) {
        [Environment]::SetEnvironmentVariable($key, $Saved[$key])
    }
}

function Invoke-Logged {
    param(
        [string]$Name,
        [string]$Exe,
        [string[]]$Arguments,
        [string]$WorkingDir = $repo,
        [hashtable]$EnvVars = @{}
    )
    $log = Join-Path $out "logs\$Name.log"
    $saved = Set-EnvMap $EnvVars
    Push-Location $WorkingDir
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $output = & $Exe @Arguments 2>&1 | ForEach-Object {
            if ($_ -is [System.Management.Automation.ErrorRecord]) {
                $_.Exception.Message.ToString()
            } else {
                $_.ToString()
            }
        }
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previous
        Pop-Location
        Restore-EnvMap $saved
    }
    $header = "$Exe $($Arguments -join ' ')"
    $lines = @($header, ('-' * $header.Length), '') + @($output)
    $lines | Set-Content -Path $log
    Write-Output "== $Name"
    if ($code -ne 0) {
        throw "$Name failed with exit code $code (log: $log)"
    }
}

function Get-CommandVersion {
    param([string]$Exe, [string[]]$Arguments)
    try {
        return ((& $Exe @Arguments 2>&1 | Select-Object -First 1) -join ' ').Trim()
    } catch {
        return 'unavailable'
    }
}

$clang = (Get-Command clang -ErrorAction SilentlyContinue).Source
if (-not $clang) {
    $fallback = 'C:\Program Files\LLVM\bin\clang.exe'
    if (Test-Path $fallback) { $clang = $fallback }
}

$cengine = Join-Path (Split-Path $repo -Parent) 'c-engine'
$metadata = [ordered]@{
    timestamp = (Get-Date).ToUniversalTime().ToString('o')
    engine_branch = ((git -C $repo branch --show-current) -join '').Trim()
    engine_revision = ((git -C $repo rev-parse HEAD) -join '').Trim()
    engine_dirty = @(git -C $repo status --porcelain)
    c_engine_revision = $(if (Test-Path (Join-Path $cengine '.git')) { ((git -C $cengine rev-parse HEAD) -join '').Trim() } else { 'missing' })
    rustc = ((rustc -vV) -join '; ')
    cargo = Get-CommandVersion cargo @('-vV')
    clang = if ($clang) { Get-CommandVersion $clang @('--version') } else { 'unavailable' }
    clang_path = $clang
    os = Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, BuildNumber, TotalVisibleMemorySize
    cpu = Get-CimInstance Win32_Processor | Select-Object -First 1 Name, NumberOfCores, NumberOfLogicalProcessors
    gpu = @(Get-CimInstance Win32_VideoController | Select-Object Name, DriverVersion, PNPDeviceID)
}
$metadata | ConvertTo-Json -Depth 6 | Set-Content (Join-Path $out 'metadata.json')

if (-not $SkipTests) {
    Invoke-Logged 'tests-workspace' cargo @('test', '--workspace')
    Invoke-Logged 'alloc-scene' cargo @('test', '-p', 'scene', '--test', 'alloc', '--', '--nocapture')
    Invoke-Logged 'alloc-physics' cargo @('test', '-p', 'physics', '--test', 'alloc', '--', '--nocapture', '--test-threads=1')
}

if (-not $SkipBuild) {
    Invoke-Logged 'build-release' cargo @('build', '--release')
    Invoke-Logged 'build-debug' cargo @('build')
}

function New-ProjectFolder {
    param([string]$Name, [string]$SceneText)
    $dir = Join-Path $out "work\$Name"
    if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
    New-Item -ItemType Directory -Force -Path $dir, (Join-Path $dir 'src'), (Join-Path $dir 'scripts'), (Join-Path $dir 'scenes'), (Join-Path $dir 'assets') | Out-Null
    $anchor = (Join-Path $repo 'crates\anchor').Replace('\', '/')
    (Get-Content -Raw (Join-Path $PSScriptRoot 'template\Cargo.toml.in')).Replace('@ANCHOR@', $anchor) | Set-Content (Join-Path $dir 'Cargo.toml')
    (Get-Content -Raw (Join-Path $PSScriptRoot 'template\project.ron')).Replace('@NAME@', $Name) | Set-Content (Join-Path $dir 'project.ron')
    Copy-Item (Join-Path $PSScriptRoot 'template\src\main.rs') (Join-Path $dir 'src\main.rs')
    Copy-Item (Join-Path $PSScriptRoot 'template\scripts\game.luau') (Join-Path $dir 'scripts\game.luau')
    Copy-Item (Join-Path $PSScriptRoot 'template\scripts\player.luau') (Join-Path $dir 'scripts\player.luau')
    $SceneText | Set-Content (Join-Path $dir 'scenes\main.ron')
    [IO.File]::WriteAllText((Join-Path $dir 'assets\.gitkeep'), '')
    Copy-Item (Join-Path $repo 'Cargo.lock') (Join-Path $dir 'Cargo.lock')
    return $dir
}

$lightScene = Get-Content -Raw (Join-Path $PSScriptRoot 'template\scenes\light.ron')
$lightDir = New-ProjectFolder 'light' $lightScene

$heavy = [System.Text.StringBuilder]::new()
[void]$heavy.AppendLine('(')
[void]$heavy.AppendLine('    guid: "00000000-0000-4000-8000-000000000002",')
[void]$heavy.AppendLine('    nodes: [')
[void]$heavy.AppendLine('        (id: 0, name: Some("Ground"), transform: (translation: (0.0, -0.5, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (80.0, 1.0, 80.0)), mesh: Some((primitive: cube, material: "c0ffee00-0000-4000-8000-000000000001")), collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: world)), rigid_body: Some((motion: static))),')
[void]$heavy.AppendLine('        (id: 1, name: Some("Player"), transform: (translation: (0.0, 1.0, 12.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)), mesh: Some((primitive: capsule, material: "c0ffee00-0000-4000-8000-000000000001")), collider: Some((shape: capsule(half_height: 0.9, radius: 0.35), layer: character)), character: Some(()), script: Some((module: "player.luau"))),')
[void]$heavy.AppendLine('        (id: 2, name: Some("Camera"), transform: (translation: (0.0, 18.0, 36.0), rotation: (-0.22975292, 0.0, 0.0, 0.97324899), scale: (1.0, 1.0, 1.0)), camera: Some((fov_y: 1.0, near: 0.1, far: 200.0))),')
[void]$heavy.AppendLine('        (id: 3, name: Some("Sun"), transform: (translation: (0.0, 0.0, 0.0), rotation: (-0.70710678, 0.0, 0.0, 0.70710678), scale: (1.0, 1.0, 1.0)), light: Some((color: (1.0, 0.96, 0.9), intensity: 3.0, kind: directional))),')
[void]$heavy.AppendLine('        (id: 4, name: Some("Environment"), transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)), environment: Some((sky: (0.06, 0.09, 0.15), ground: (0.03, 0.03, 0.035), ambient_intensity: 0.5))),')
$id = 5
for ($iz = 0; $iz -lt 32; $iz++) {
    for ($ix = 0; $ix -lt 32; $ix++) {
        $x = -31.0 + 2.0 * $ix
        $z = -31.0 + 2.0 * $iz
        if ([math]::Abs($x) -lt 8.0 -and [math]::Abs($z) -lt 8.0) { continue }
        $height = 1.0 + (($ix + $iz) % 4)
        $y = $height * 0.5
        $line = "        (id: $id, transform: (translation: ($x, $y, $z), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, $height, 1.0)), mesh: Some((primitive: cube, material: `"c0ffee00-0000-4000-8000-000000000001`")), collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: prop)), rigid_body: Some((motion: static))),"
        [void]$heavy.AppendLine($line)
        $id++
    }
}
for ($col = 0; $col -lt 16; $col++) {
    $cx = -1.65 + 1.1 * ($col % 4)
    $cz = -1.65 + 1.1 * [math]::Floor($col / 4)
    for ($layer = 0; $layer -lt 8; $layer++) {
        $y = 0.5 + 0.9 * $layer
        $line = "        (id: $id, transform: (translation: ($cx, $y, $cz), rotation: (0.0, 0.0, 0.0, 1.0), scale: (0.8, 0.8, 0.8)), mesh: Some((primitive: cube, material: `"c0ffee00-0000-4000-8000-000000000001`")), collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: prop)), rigid_body: Some((motion: dynamic, gravity_factor: 0.0))),"
        [void]$heavy.AppendLine($line)
        $id++
    }
}
[void]$heavy.AppendLine('    ],')
[void]$heavy.AppendLine('    game_camera: Some(2),')
[void]$heavy.AppendLine(')')
$heavyDir = New-ProjectFolder 'heavy' $heavy.ToString()

$fixtureTarget = Join-Path $out 'cargo-target'
$fixtureExe = Join-Path $fixtureTarget 'release\anchor-baseline.exe'
if (-not $SkipBuild -or -not (Test-Path $fixtureExe)) {
    Invoke-Logged 'build-fixture' cargo @('build', '--release', '--offline') $lightDir @{ CARGO_TARGET_DIR = $fixtureTarget }
}

function Invoke-WithEnv {
    param([hashtable]$EnvVars, [scriptblock]$Body)
    $saved = Set-EnvMap $EnvVars
    try {
        return & $Body
    } finally {
        Restore-EnvMap $saved
    }
}

$editorReport = Join-Path $out 'editor-first-open.json'
$editorOut = Join-Path $out 'logs\editor-first-open.out'
$editorErr = Join-Path $out 'logs\editor-first-open.err'
$proc = Invoke-WithEnv @{
    ANCHOR_BASELINE_REPORT = $editorReport
    ANCHOR_BASELINE_WARMUP = '0'
    ANCHOR_BASELINE_FRAMES = '3'
} {
    Start-Process -FilePath $fixtureExe -ArgumentList '--project', (Join-Path $lightDir 'project.ron') -PassThru -RedirectStandardOutput $editorOut -RedirectStandardError $editorErr
}
$null = $proc.Handle
if (-not $proc.WaitForExit(60000)) { $proc.Kill(); throw 'editor first-open timed out' }
if ($proc.ExitCode -ne 0) { throw "editor first-open failed with exit code $($proc.ExitCode)" }
if (-not (Test-Path (Join-Path $lightDir 'editor.ron'))) { throw 'editor first-open did not create editor.ron' }
if (-not (Test-Path (Join-Path $lightDir 'engine.ron'))) { throw 'editor first-open did not create engine.ron' }
Copy-Item (Join-Path $lightDir 'editor.ron') (Join-Path $heavyDir 'editor.ron')
Copy-Item (Join-Path $lightDir 'engine.ron') (Join-Path $heavyDir 'engine.ron')

function Measure-Scenario {
    param([string]$Name, [string]$ProjectDir)
    $report = Join-Path $out "$Name.json"
    $stdout = Join-Path $out "logs\$Name.stdout.log"
    $stderr = Join-Path $out "logs\$Name.stderr.log"
    Remove-Item -Force -ErrorAction SilentlyContinue $report, "$report.frames.csv", $stdout, $stderr
    $proc = Invoke-WithEnv @{
        ANCHOR_BASELINE_REPORT = $report
        ANCHOR_BASELINE_WARMUP = $Warmup.ToString()
        ANCHOR_BASELINE_FRAMES = $Frames.ToString()
    } {
        Start-Process -FilePath $fixtureExe -ArgumentList '--game', '--project', (Join-Path $ProjectDir 'project.ron') -PassThru -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    }
    $null = $proc.Handle
    $peak = 0L
    $stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
    while (-not $proc.HasExited) {
        try {
            $proc.Refresh()
            if ($proc.PeakWorkingSet64 -gt $peak) { $peak = $proc.PeakWorkingSet64 }
        } catch {}
        if ($stopwatch.Elapsed.TotalSeconds -gt 240) {
            $proc.Kill()
            throw "$Name timed out"
        }
        Start-Sleep -Milliseconds 20
    }
    $stopwatch.Stop()
    if ($proc.ExitCode -ne 0) {
        throw "$Name failed with exit code $($proc.ExitCode) (see $stderr)"
    }
    if (-not (Test-Path $report)) {
        throw "$Name produced no baseline report (see $stderr)"
    }
    $frames = Get-Content -Raw $report | ConvertFrom-Json
    $allocLine = (Get-Content $stdout -ErrorAction SilentlyContinue | Select-String -Pattern 'baseline allocations:').Line
    return [ordered]@{
        scenario = $Name
        wall_ms = [math]::Round($stopwatch.Elapsed.TotalMilliseconds, 1)
        peak_working_set_mb = [math]::Round($peak / 1MB, 1)
        startup_ms = $frames.startup_ms
        frame_ms = $frames.frame_ms
        cpu_ms = $frames.cpu_ms
        gpu_ms = $frames.gpu_ms
        allocation_events_per_frame = $frames.allocation_events_per_frame
        total_allocs = $frames.total_allocs
        total_reallocs = $frames.total_reallocs
        total_deallocs = $frames.total_deallocs
        ticks = $frames.ticks
        tick_frames = $frames.tick_frames
        allocations = $allocLine
    }
}

$measurements = @(
    (Measure-Scenario 'light' $lightDir),
    (Measure-Scenario 'heavy' $heavyDir)
)

Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class AnchorBaselineCapture {
    public delegate bool EnumProc(IntPtr hWnd, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr lParam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr hWnd, System.Text.StringBuilder text, int max);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdcBlt, uint flags);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    public static IntPtr FindTitle(string title) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, l) => {
            var text = new System.Text.StringBuilder(256);
            GetWindowText(h, text, 256);
            if (text.ToString() == title) { found = h; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }
}
"@

function Capture-Screenshot {
    param([string]$Name, [string]$ProjectDir)
    $stdout = Join-Path $out "logs\screenshot-$Name.stdout.log"
    $stderr = Join-Path $out "logs\screenshot-$Name.stderr.log"
    $proc = Start-Process -FilePath $fixtureExe -ArgumentList '--game', '--project', (Join-Path $ProjectDir 'project.ron') -PassThru -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    $null = $proc.Handle
    try {
        $hwnd = [IntPtr]::Zero
        for ($attempt = 0; $attempt -lt 600; $attempt++) {
            Start-Sleep -Milliseconds 50
            $proc.Refresh()
            if ($proc.HasExited) { throw "screenshot process exited early (see $stderr)" }
            $found = [AnchorBaselineCapture]::FindTitle('Anchor Engine')
            if ($found -ne [IntPtr]::Zero) { $hwnd = $found; break }
        }
        if ($hwnd -eq [IntPtr]::Zero) { throw 'screenshot window never appeared' }
        Start-Sleep -Milliseconds $ScreenshotWaitMs
        $proc.Refresh()
        $hwnd = [AnchorBaselineCapture]::FindTitle('Anchor Engine')
        if ($hwnd -eq [IntPtr]::Zero) { throw 'screenshot window disappeared' }
        $rect = New-Object AnchorBaselineCapture+RECT
        [void][AnchorBaselineCapture]::GetWindowRect($hwnd, [ref]$rect)
        $width = $rect.Right - $rect.Left
        $height = $rect.Bottom - $rect.Top
        if ($width -le 0 -or $height -le 0) { throw 'screenshot window has an empty rect' }
        $bitmap = New-Object System.Drawing.Bitmap $width, $height
        $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
        $hdc = $graphics.GetHdc()
        try {
            $ok = [AnchorBaselineCapture]::PrintWindow($hwnd, $hdc, 2)
        } finally {
            $graphics.ReleaseHdc($hdc)
            $graphics.Dispose()
        }
        $path = Join-Path $out "screenshots\$Name.png"
        $bitmap.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
        $bitmap.Dispose()
        if (-not $ok) { throw 'PrintWindow failed' }
        return [ordered]@{
            scenario = $Name
            path = $path
            width = $width
            height = $height
            bytes = (Get-Item $path).Length
            sha256 = (Get-FileHash $path -Algorithm SHA256).Hash.ToLowerInvariant()
        }
    } finally {
        if (-not $proc.HasExited) { $proc.Kill(); $proc.WaitForExit() }
    }
}

$screenshots = @()
if (-not $SkipScreenshots) {
    $screenshots = @(
        (Capture-Screenshot 'light' $lightDir),
        (Capture-Screenshot 'heavy' $heavyDir)
    )
}

$engineRelease = Join-Path $repo 'target\release\engine.exe'
$engineDebug = Join-Path $repo 'target\debug\engine.exe'
$sizes = [ordered]@{
    engine_release_bytes = if (Test-Path $engineRelease) { (Get-Item $engineRelease).Length } else { 0 }
    engine_release_pdb_bytes = if (Test-Path (Join-Path $repo 'target\release\engine.pdb')) { (Get-Item (Join-Path $repo 'target\release\engine.pdb')).Length } else { 0 }
    engine_debug_bytes = if (Test-Path $engineDebug) { (Get-Item $engineDebug).Length } else { 0 }
    fixture_release_bytes = if (Test-Path $fixtureExe) { (Get-Item $fixtureExe).Length } else { 0 }
}

$summary = [ordered]@{
    metadata = $metadata
    sizes = $sizes
    measurements = $measurements
    screenshots = $screenshots
    warmup_frames = $Warmup
    recorded_frames = $Frames
}
$summary | ConvertTo-Json -Depth 10 | Set-Content (Join-Path $out 'summary.json')
Write-Output (Join-Path $out 'summary.json')
