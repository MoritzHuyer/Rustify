# Macht aus dem aktuellen Stand eine neue Version im Ordner "fertig".
# Installierte Rustifys, die dort oder in einer Kopie davon nachsehen, aktualisieren sich dann selbst.
# Vorher die Version in Cargo.toml erhoehen. Mit -Exe wird ein schon gebautes Programm benutzt.
param([string]$Exe)
$ErrorActionPreference = 'Stop'
if (-not $Exe) {
    # Der Name des Windows-Kontos soll nicht im fertigen Programm stehen. Diese Angaben ersetzen
    # die aus .cargo\config.toml, darum steht crt-static hier noch einmal.
    $flags = '-Ctarget-feature=+crt-static', "--remap-path-prefix=$env:USERPROFILE=home"
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f
    cargo build --release --manifest-path "$PSScriptRoot\Cargo.toml"
    if ($LASTEXITCODE -ne 0) { throw 'Der Bau hat nicht geklappt.' }
    $Exe = "$PSScriptRoot\target\release\rustify.exe"
}
$target = "$PSScriptRoot\fertig"
New-Item -ItemType Directory -Force $target | Out-Null
$version = (Get-Item $Exe).VersionInfo.FileVersion
$info = [ordered]@{
    version = $version
    size    = (Get-Item $Exe).Length
    sha256  = (Get-FileHash $Exe -Algorithm SHA256).Hash.ToLower()
}
# Erst das Programm, dann die Info: So wird nie eine halbe Version angeboten.
Copy-Item $Exe "$target\Rustify-Setup.exe" -Force
[IO.File]::WriteAllText("$target\latest.json", ($info | ConvertTo-Json))
"Rustify $version liegt in $target"
