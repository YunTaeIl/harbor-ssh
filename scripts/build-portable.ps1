[CmdletBinding()]
param(
    [string]$OutputDirectory = (Join-Path $PSScriptRoot '../dist/rust'),
    [switch]$Versioned
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$manifest = Join-Path $repo 'native/desktop/Cargo.toml'
$target = 'x86_64-pc-windows-msvc'
$name = 'Harbor-SSH-Rust-x64.exe'
$previousFlags = $env:CARGO_ENCODED_RUSTFLAGS
$destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$flags = @(
    '-C', 'target-feature=+crt-static',
    '-C', 'link-arg=/Brepro',
    '-C', 'link-arg=/PDBALTPATH:%_PDB%',
    "--remap-path-prefix=$repo=/src/harbor-ssh"
)
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$flags += "--remap-path-prefix=$(Join-Path $cargoHome 'registry/src')=/cargo/registry/src"
try {
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
    $records = & cargo build --locked --release --target $target --bin harbor-desktop --manifest-path $manifest --message-format=json-render-diagnostics
    if ($LASTEXITCODE) { throw "cargo build failed with exit code $LASTEXITCODE" }
    $artifacts = @($records | ForEach-Object {
        $record = ConvertFrom-Json -InputObject $_
        if ($record.reason -eq 'compiler-artifact' -and $record.target.name -eq 'harbor-desktop' -and $record.executable) {
            $record.executable
        }
    })
    if ($artifacts.Count -ne 1) { throw 'Cargo did not identify exactly one desktop executable.' }
    $binary = Get-Item -LiteralPath $artifacts[0]
    $version = $binary.VersionInfo
    if ($version.ProductName -ne 'Harbor SSH' -or $version.OriginalFilename -ne $name) {
        throw 'The executable is missing its Windows product resources.'
    }
    if ($Versioned) {
        if ($version.ProductVersion -notmatch '^(\d+\.\d+\.\d+)\.0$') {
            throw 'Expected a three-part release version in the Windows product resources.'
        }
        $name = "Harbor-SSH-Rust-$($Matches[1])-x64.exe"
    }
    [void][IO.Directory]::CreateDirectory($destination)
    $final = Join-Path $destination $name
    $staged = Join-Path $destination ('.harbor-build-' + [guid]::NewGuid().ToString('N') + '.tmp')
    try {
        [IO.File]::Copy($binary.FullName, $staged, $false)
        if ([IO.File]::Exists($final)) {
            [IO.File]::Replace($staged, $final, [System.Management.Automation.Language.NullString]::Value)
        } else {
            [IO.File]::Move($staged, $final)
        }
    } finally {
        if ([IO.File]::Exists($staged)) { [IO.File]::Delete($staged) }
    }
    Get-FileHash -LiteralPath $final -Algorithm SHA256
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previousFlags
}
