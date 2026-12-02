param([string]$OutputDirectory = (Join-Path $PSScriptRoot '..\dist'))
$ErrorActionPreference = 'Stop'
$manifest = Join-Path $PSScriptRoot '..\native\desktop\Cargo.toml'
$env:CARGO_ENCODED_RUSTFLAGS = '-C' + [char]31 + 'target-feature=+crt-static'
$target = 'x86_64-pc-windows-msvc'
$records = & cargo build --manifest-path $manifest --locked --release --target $target --message-format=json-render-diagnostics
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$binary = $records | ForEach-Object {
    $record = ConvertFrom-Json -InputObject $_
    if ($record.reason -eq 'compiler-artifact' -and $record.target.name -eq 'harbor-desktop' -and $record.executable) {
        $record.executable
    }
}
if (!$binary -or !(Test-Path -LiteralPath $binary -PathType Leaf)) { throw 'Missing desktop preview executable.' }
[IO.Directory]::CreateDirectory($OutputDirectory) | Out-Null
$destination = Join-Path $OutputDirectory 'Harbor-SSH-Rust-Preview-x64.exe'
Copy-Item -LiteralPath $binary -Destination $destination
Get-FileHash -LiteralPath $destination -Algorithm SHA256
