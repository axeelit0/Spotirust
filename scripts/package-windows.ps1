param([string]$BuildDirectory)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
if (!$BuildDirectory) { $BuildDirectory = Join-Path $root 'target/release' }
$version = (Select-String '^version = "([^"]+)"' "$root/Cargo.toml").Matches[0].Groups[1].Value
$out = New-Item -ItemType Directory -Force -Path "$root/dist/windows"
$portable = Join-Path $out "Spotirust-$version-windows-x86_64.exe"
$setup = Join-Path $out "Spotirust-$version-windows-x86_64-Setup.exe"
$source = Get-Item -LiteralPath (Join-Path $BuildDirectory 'Spotirust.exe')
if ($source.VersionInfo.ProductVersion -ne $version) { throw "Expected Spotirust $version, found $($source.VersionInfo.ProductVersion)" }
Copy-Item -LiteralPath $source.FullName -Destination $portable -Force
Copy-Item $portable $setup -Force
# Setup removes this trailer when it installs the portable payload.
[IO.File]::AppendAllText($setup, "Spotirust.Setup.v1", [Text.Encoding]::ASCII)
$files = Get-Item $portable, $setup
$sums = Join-Path $out 'SHA256SUMS.txt'
$lines = foreach ($file in $files) {
    $sha = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    "$sha  $($file.Name)"
}
[IO.File]::WriteAllLines($sums, [string[]]$lines, [Text.Encoding]::ASCII)
Get-Item $portable, $setup, $sums
