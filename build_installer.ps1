# Builds dist\AntinomyModManager-Setup-<version>.exe. Needs Rust and the Visual Studio build tools.
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$repo = $here
$out = Join-Path $here 'target\dist'
$payload = Join-Path $out 'payload'
$utf8 = New-Object System.Text.UTF8Encoding $false

function Invoke-Cargo {
    & cargo @args
    if ($LASTEXITCODE) { throw "cargo $($args[0]) failed" }
}

# Built apart from everyday builds: these flags keep the names of this PC's folders out of the programs
$folders = @{ $repo = 'app'; $env:USERPROFILE = 'home' }
if ($env:CARGO_HOME) { $folders[$env:CARGO_HOME] = 'cargo' }
$flags = @('-Ctarget-feature=+crt-static') + ($folders.Keys | Sort-Object Length | ForEach-Object { "--remap-path-prefix=$_=$($folders[$_])" })
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f
$env:CARGO_TARGET_DIR = $out
Remove-Item Env:ANTINOMY_PAYLOAD -ErrorAction SilentlyContinue
try {
    Set-Location $here
    $version = ((Invoke-Cargo metadata --no-deps --format-version 1) | ConvertFrom-Json).packages[0].version
    if (-not (Select-String -Path installer\Cargo.toml -Pattern "^version = `"$([regex]::Escape($version))`"" -Quiet)) {
        throw "installer\Cargo.toml has to have version $version too"
    }
    Invoke-Cargo build --release --locked
    Invoke-Cargo build --release --locked --manifest-path installer\Cargo.toml --bin uninstall

    if (Test-Path $payload) { Remove-Item $payload -Recurse -Force }
    New-Item -ItemType Directory "$payload\tools" | Out-Null
    Copy-Item "$out\release\AntinomyModManager.exe", "$out\release\uninstall.exe" $payload
    Copy-Item "$repo\tools\7z.exe", "$repo\tools\7z.dll" "$payload\tools"
    Copy-Item "$repo\LICENSE" "$payload\LICENSE.txt"

    # Every library in the programs, with the text of its license
    $used = @{}
    foreach ($manifest in 'Cargo.toml', 'installer\Cargo.toml') {
        foreach ($line in Invoke-Cargo tree --manifest-path $manifest -e normal --target x86_64-pc-windows-msvc --prefix none -f '{p}') {
            if ($line -match '^(\S+) v(\S+)') { $used["$($matches[1]) $($matches[2])"] = $true }
        }
    }
    $packages = foreach ($manifest in 'Cargo.toml', 'installer\Cargo.toml') {
        ((Invoke-Cargo metadata --manifest-path $manifest --format-version 1 --filter-platform x86_64-pc-windows-msvc) | ConvertFrom-Json).packages
    }
    $rows = @()
    $texts = [ordered]@{}
    foreach ($p in $packages | Where-Object { $_.source -and $used["$($_.name) $($_.version)"] } | Sort-Object name, version -Unique) {
        $rows += "| $($p.name) $($p.version) | $($p.license) | $($p.repository) |"
        $folder = Split-Path $p.manifest_path
        foreach ($file in Get-ChildItem $folder -Recurse -Depth 1 -File | Where-Object { $_.Name -match '^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)' }) {
            $text = [IO.File]::ReadAllText($file.FullName).Replace("`r`n", "`n").Trim()
            if (-not $texts.Contains($text)) { $texts[$text] = @() }
            $texts[$text] += "$($p.name) $($p.version)"
        }
    }
    $all = [IO.File]::ReadAllText("$repo\THIRD_PARTY_LICENSES.md").TrimEnd() + "`n`n---`n`n## All Rust libraries`n`n| Library | License | Source |`n| :--- | :--- | :--- |`n" + ($rows -join "`n") + "`n"
    $all += "`nLibraries without a text of their own below use one of the standard licenses that others here come with.`n"
    foreach ($file in Get-ChildItem "$repo\licenses" -File | Sort-Object Name) {
        $all += "`n---`n`n$($file.BaseName):`n`n``````text`n$([IO.File]::ReadAllText($file.FullName).Trim())`n```````n"
    }
    foreach ($text in $texts.Keys) {
        $all += "`n---`n`nFor " + (($texts[$text] | Select-Object -Unique) -join ', ') + ":`n`n``````text`n$text`n```````n"
    }
    [IO.File]::WriteAllText("$payload\THIRD_PARTY_LICENSES.md", $all, $utf8)

    $env:ANTINOMY_PAYLOAD = $payload
    Invoke-Cargo build --release --locked --manifest-path installer\Cargo.toml --bin setup
    New-Item -ItemType Directory -Force "$here\dist" | Out-Null
    $setup = "$here\dist\AntinomyModManager-Setup-$version.exe"
    Copy-Item "$out\release\setup.exe" $setup -Force

    foreach ($program in "$payload\AntinomyModManager.exe", "$payload\uninstall.exe", $setup) {
        $bytes = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($program))
        if ($bytes.IndexOf($env:USERPROFILE, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "$program names this PC's folders" }
    }
    Write-Host ("Built {0} ({1:N1} MB, {2} libraries)" -f $setup, ((Get-Item $setup).Length / 1MB), $rows.Count)
} finally {
    Remove-Item Env:CARGO_ENCODED_RUSTFLAGS, Env:CARGO_TARGET_DIR, Env:ANTINOMY_PAYLOAD -ErrorAction SilentlyContinue
}
