# Repeatable multi-refresh-rate timing baseline runner for Kid Icarus: Uprising PC Port.
# Runs the same saved state and simulation-time input sequence at 30, 60, 120, and 144 Hz,
# captures hardware/build/settings metadata, and writes baseline_report.json + baseline_report.md.
#
# Usage (from Windows PowerShell):
#   .\kiu\scripts\timing_baseline.ps1 -Rom <path-to-rom> -State <path-to-state>
#
# Keeps benchmark.ps1 untouched; uses kiutrace's `timing` command.
param(
    [Parameter(Mandatory = $true)][string]$Rom,
    [Parameter(Mandatory = $true)][string]$State,
    [ValidateRange(1, 10)][int]$Scale = 3,
    [double]$DurationSeconds = 5.0,
    [int]$WarmupFrames = 90,
    [double[]]$RefreshRates = @(30, 60, 120, 144),
    [string]$Sequence = (Join-Path $PSScriptRoot 'timing_sequence_default.seq'),
    [string]$OutDir = '',
    [string]$KiutraceExe = '',
    [string]$Library = (Join-Path $env:APPDATA '3dsrecomp\0004000000030100.dll'),
    [switch]$NoHooks,
    [switch]$CpuShaders,
    [switch]$HostProfile,
    [switch]$GpuProfile,
    [switch]$NoAliasCopies,
    [switch]$NoVariableStep
)

$ErrorActionPreference = 'Stop'
$kiuRoot = Split-Path $PSScriptRoot -Parent
$repoRoot = Split-Path $kiuRoot -Parent

if ([string]::IsNullOrWhiteSpace($KiutraceExe)) {
    $distExe = Join-Path $kiuRoot 'dist\kiutrace-perf.exe'
    $releaseExe = Join-Path $repoRoot 'target\release\kiutrace.exe'
    if (Test-Path -LiteralPath $distExe -PathType Leaf) {
        $KiutraceExe = $distExe
    } elseif (Test-Path -LiteralPath $releaseExe -PathType Leaf) {
        $KiutraceExe = $releaseExe
    } else {
        throw "Missing kiutrace binary. Build with 'cargo build --release -p kiutrace' or place kiutrace-perf.exe in $distExe"
    }
}

foreach ($file in @($KiutraceExe, $Library, $Rom, $State)) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        throw "Missing file: $file"
    }
}
if (-not [string]::IsNullOrWhiteSpace($Sequence) -and -not (Test-Path -LiteralPath $Sequence -PathType Leaf)) {
    throw "Missing input sequence file: $Sequence"
}

$KiutraceExe = (Resolve-Path -LiteralPath $KiutraceExe).ProviderPath
$Library = (Resolve-Path -LiteralPath $Library).ProviderPath
$Rom = (Resolve-Path -LiteralPath $Rom).ProviderPath
$State = (Resolve-Path -LiteralPath $State).ProviderPath
if (-not [string]::IsNullOrWhiteSpace($Sequence)) {
    $Sequence = (Resolve-Path -LiteralPath $Sequence).ProviderPath
}

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path ([IO.Path]::GetTempPath()) ('kiu-timing-baseline-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
}
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$OutDir = (Resolve-Path -LiteralPath $OutDir).ProviderPath

Copy-Item -LiteralPath $State -Destination (Join-Path $OutDir 'state.state') -Force
if (-not [string]::IsNullOrWhiteSpace($Sequence)) {
    Copy-Item -LiteralPath $Sequence -Destination (Join-Path $OutDir 'sequence.seq') -Force
}

# Collect hardware, OS, and build metadata (best-effort; never fail if WMI is restricted)
function Get-HardwareMetadata {
    $cpu = $null
    $gpus = @()
    $os = $null
    $ramGb = $null
    try {
        $p = Get-CimInstance Win32_Processor -ErrorAction Stop | Select-Object -First 1
        $cpu = @{
            name = $p.Name
            cores = $p.NumberOfCores
            logical_processors = $p.NumberOfLogicalProcessors
            max_clock_mhz = $p.MaxClockSpeed
        }
    } catch {}
    try {
        $gpus = @(Get-CimInstance Win32_VideoController -ErrorAction Stop | ForEach-Object {
            @{
                name = $_.Name
                driver_version = $_.DriverVersion
                current_refresh_rate_hz = $_.CurrentRefreshRate
            }
        })
    } catch {}
    try {
        $o = Get-CimInstance Win32_OperatingSystem -ErrorAction Stop
        $os = "$($o.Caption) ($($o.Version))"
        $ramGb = [math]::Round(($o.TotalVisibleMemorySize / 1MB), 2)
    } catch {}
    $gitSha = ''
    $gitBranch = ''
    try {
        $gitSha = (& git -C $repoRoot rev-parse --short HEAD 2>$null) -join ''
        $gitBranch = (& git -C $repoRoot rev-parse --abbrev-ref HEAD 2>$null) -join ''
    } catch {}
    return @{
        timestamp_utc = (Get-Date).ToUniversalTime().ToString('o')
        git_sha = $gitSha
        git_branch = $gitBranch
        os = $os
        ram_gb = $ramGb
        cpu = $cpu
        gpus = $gpus
    }
}

$metadata = Get-HardwareMetadata
$runSettings = @{
    scale = $Scale
    duration_seconds = $DurationSeconds
    warmup_frames = $WarmupFrames
    refresh_rates_hz = $RefreshRates
    hooks_enabled = (-not $NoHooks)
    variable_step_enabled = (-not $NoVariableStep)
    cpu_shaders = [bool]$CpuShaders
    host_profile = [bool]$HostProfile
    gpu_profile = [bool]$GpuProfile
    alias_copies = (-not $NoAliasCopies)
    sequence_file = $(if ([string]::IsNullOrWhiteSpace($Sequence)) { $null } else { [IO.Path]::GetFileName($Sequence) })
}

$envVars = @{
    KIUTRACE_LIB = $Library
    KIUTRACE_DIRECT = '1'
    KIUTRACE_SCALE = "$Scale"
    KIUTRACE_NO_HOOKS = $(if ($NoHooks) { '1' } else { $null })
    ZAKURO_CPU_SHADERS = $(if ($CpuShaders) { '1' } else { $null })
    ZAKURO_GPU_SHADERS = $null
    ZAKURO_GPU_TIMES = $(if ($HostProfile -or $GpuProfile) { '1' } else { $null })
    ZAKURO_GPU_ALIAS_COPY = $(if ($NoAliasCopies) { '0' } else { $null })
    RUST_LOG = 'error,zakuro_core::loader=info,zakuro_gpu::times=info'
}

$previousEnv = @{}
foreach ($key in $envVars.Keys) {
    $previousEnv[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
    [Environment]::SetEnvironmentVariable($key, $envVars[$key], 'Process')
}

$runs = @()
Push-Location $OutDir
try {
    foreach ($hz in $RefreshRates) {
        $tag = ($hz.ToString([Globalization.CultureInfo]::InvariantCulture) -replace '\.', '_') + 'hz'
        $jsonFile = "timing_$tag.json"
        $cmdFile = Join-Path $OutDir "commands_$tag.txt"
        $logFile = Join-Path $OutDir "run_$tag.log"

        $commands = @('load state.state', 'overclock 2')
        if (-not $NoHooks) {
            $commands += @('wide 1.7777778', 'hud 0.6', 'narrtop', 'portraits 0.5', 'mirror', 'pausetop')
        }
        if (-not $NoVariableStep) {
            $commands += 'variable 1'
        }
        $commands += @('checkcode', "run $WarmupFrames")

        $timingLine = "timing $($hz.ToString([Globalization.CultureInfo]::InvariantCulture)) $($DurationSeconds.ToString([Globalization.CultureInfo]::InvariantCulture)) $jsonFile"
        if (-not [string]::IsNullOrWhiteSpace($Sequence)) {
            $timingLine += ' seq=sequence.seq'
        }
        if ($HostProfile) {
            $timingLine += ' host'
        }
        $commands += $timingLine
        $commands | Set-Content -LiteralPath $cmdFile -Encoding UTF8

        Write-Host "Running timing baseline at $hz Hz ($DurationSeconds s simulation)..."
        & $KiutraceExe $Rom $cmdFile $OutDir *> $logFile
        if ($LASTEXITCODE -ne 0) {
            throw "Timing baseline failed at $hz Hz; see $logFile"
        }

        $jsonPath = Join-Path $OutDir $jsonFile
        if (-not (Test-Path -LiteralPath $jsonPath -PathType Leaf)) {
            throw "Expected JSON report missing: $jsonPath"
        }
        $parsed = Get-Content -LiteralPath $jsonPath -Raw | ConvertFrom-Json
        $gpuLines = @(Get-Content -LiteralPath $logFile | Select-String 'drawing on|zakuro_gpu::times' | ForEach-Object { $_.Line })
        $runs += [ordered]@{
            target_hz = $hz
            json_file = $jsonFile
            log_file = "run_$tag.log"
            gpu_log_lines = $gpuLines
            report = $parsed
        }
    }
} finally {
    Pop-Location
    foreach ($key in $previousEnv.Keys) {
        [Environment]::SetEnvironmentVariable($key, $previousEnv[$key], 'Process')
    }
}

$combined = [ordered]@{
    schema_version = 1
    metadata = $metadata
    settings = $runSettings
    runs = $runs
}

$combinedJsonPath = Join-Path $OutDir 'baseline_report.json'
$combined | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $combinedJsonPath -Encoding UTF8

# Build concise Markdown summary table
$md = New-Object System.Text.StringBuilder
[void]$md.AppendLine('# Timing Baseline Report')
[void]$md.AppendLine()
[void]$md.AppendLine("- **Timestamp (UTC):** $($metadata.timestamp_utc)")
[void]$md.AppendLine("- **Git:** ``$($metadata.git_branch)`` @ ``$($metadata.git_sha)``")
[void]$md.AppendLine("- **OS:** $($metadata.os) | **RAM:** $($metadata.ram_gb) GB")
if ($metadata.cpu) {
    [void]$md.AppendLine("- **CPU:** $($metadata.cpu.name) ($($metadata.cpu.cores)C/$($metadata.cpu.logical_processors)T)")
}
if ($metadata.gpus.Count -gt 0) {
    $gpuSummary = ($metadata.gpus | ForEach-Object { "$($_.name) (driver $($_.driver_version))" }) -join '; '
    [void]$md.AppendLine("- **GPU:** $gpuSummary")
}
[void]$md.AppendLine("- **Settings:** scale=$($Scale)x, duration=$($DurationSeconds)s, warmup=$WarmupFrames frames, variable_step=$($runSettings.variable_step_enabled), hooks=$($runSettings.hooks_enabled), sequence=$($runSettings.sequence_file)")
[void]$md.AppendLine()
[void]$md.AppendLine('| Target Hz | Budget (ms) | Frames | Sim (s) | Wall (s) | Realtime | Eff FPS | Avg (ms) | P50 (ms) | P95 (ms) | P99 (ms) | Max (ms) | StdDev (ms) | Over-Budget | Est Dropped | Input Avg / P95 (ms) |')
[void]$md.AppendLine('| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |')

foreach ($entry in $runs) {
    $r = $entry.report
    $f = $r.host_frame_ms
    $il = $r.input_latency
    $inputCol = if ($il.event_count -gt 0) {
        '{0:N2} / {1:N2}' -f $il.total_ms.avg_ms, $il.total_ms.p95_ms
    } else {
        'n/a'
    }
    $line = '| {0:N0} | {1:N2} | {2} | {3:N3} | {4:N3} | {5:N2}x | {6:N1} | {7:N2} | {8:N2} | {9:N2} | {10:N2} | {11:N2} | {12:N2} | {13}/{2} ({14:N1}%) | {15} | {16} |' -f `
        $r.target_hz, $r.frame_budget_ms, $r.frames_run, $r.simulation_seconds, $r.host_wall_seconds, `
        $r.realtime_ratio, $r.effective_fps, $f.avg_ms, $f.p50_ms, $f.p95_ms, $f.p99_ms, $f.max_ms, `
        $f.stddev_ms, $r.over_budget_frames, $r.over_budget_pct, $r.estimated_dropped_refreshes, $inputCol
    [void]$md.AppendLine($line)
}

$combinedMdPath = Join-Path $OutDir 'baseline_report.md'
$md.ToString() | Set-Content -LiteralPath $combinedMdPath -Encoding UTF8

Write-Output $md.ToString()
Write-Output "Combined JSON report: $combinedJsonPath"
Write-Output "Combined Markdown report: $combinedMdPath"
