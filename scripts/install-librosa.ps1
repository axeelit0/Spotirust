$ErrorActionPreference = 'Stop'
$root = Join-Path $env:LOCALAPPDATA 'spotirust\models\librosa-0.11'
New-Item -ItemType Directory -Force -Path $root | Out-Null
$wheel = Join-Path $root 'uv.zip'
$uv = Join-Path $root 'uv.exe'
$sha = 'cda349c9ea53644d8d9ceae30db71616b733eb5330375ab4259765aef494b74e'
Invoke-WebRequest -UseBasicParsing -Uri 'https://files.pythonhosted.org/packages/38/82/94f08992eeb193dc3d5baac437d1867cd37f040f34c7b1a4b1bde2bc4b4b/uv-0.8.22-py3-none-win_amd64.whl' -OutFile $wheel
if ((Get-FileHash $wheel -Algorithm SHA256).Hash -ne $sha) { throw 'Invalid uv archive' }
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::OpenRead($wheel)
try {
    $entry = $archive.Entries | Where-Object Name -eq 'uv.exe'
    [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $uv, $true)
} finally { $archive.Dispose() }
$env:UV_PYTHON_INSTALL_DIR = Join-Path $root 'runtime'
$env:UV_CACHE_DIR = Join-Path $root 'cache'
$env:UV_NO_CONFIG = '1'
$venv = Join-Path $root 'env'
$python = Join-Path $venv 'Scripts\python.exe'
if (!(Test-Path $python)) {
    & $uv venv --native-tls --python 3.12 --managed-python $venv
    if ($LASTEXITCODE) { throw 'Python setup failed' }
}
& $uv pip install --native-tls --only-binary :all: --python $python 'librosa==0.11.0' 'numpy==2.2.6' 'numba==0.61.2' 'scipy==1.15.3'
if ($LASTEXITCODE) { throw 'Librosa setup failed' }
& $python -I -c "import librosa, numpy; librosa.beat.beat_track(onset_envelope=numpy.zeros(256)); print(librosa.__version__)"
if ($LASTEXITCODE) { throw 'Librosa test failed' }
Set-Content -LiteralPath (Join-Path $root 'ready') -Value '0.11.0'
