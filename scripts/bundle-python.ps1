# Builds src-tauri/python-bundle/windows: a private Python 3.12 (python-build-standalone) with the
# bridges package installed, so the app needs nothing else on the user's computer.
#   pwsh scripts/bundle-python.ps1 [-Bridges <folder with pyproject.toml of the server>] 
param(
    [string]$Bridges = (Join-Path $PSScriptRoot "..\..\architecture-apps-mcp\server")
)
$ErrorActionPreference = "Stop"

# Pinned: exact release and checksum (from the release's SHA256SUMS).
$Tag = "20261211"
$File = "cpython-3.12.16+$Tag-x86_64-pc-windows-msvc-install_only.tar.gz"
$Sha256 = "f9dad5bbd14035202bf9598e2032ac15d3036b6ab3e1acaaa13d3f9986168b82"

$Root = Resolve-Path (Join-Path $PSScriptRoot "..")
$Out = Join-Path $Root "src-tauri\python-bundle\windows"
$Cache = Join-Path $Root "target\bundle-cache"
New-Item -ItemType Directory -Force $Cache | Out-Null
$Archive = Join-Path $Cache $File
if (-not (Test-Path $Archive)) {
    $Url = "https://github.com/astral-sh/python-build-standalone/releases/download/$Tag/" + $File.Replace("+", "%2B")
    Invoke-WebRequest $Url -OutFile $Archive
}
$Actual = (Get-FileHash $Archive -Algorithm SHA256).Hash.ToLower()
if ($Actual -ne $Sha256) { throw "Checksum mismatch for $File : $Actual" }

if (Test-Path $Out) { Remove-Item -Recurse -Force $Out }
$Tmp = Join-Path $Cache "extract-windows"
if (Test-Path $Tmp) { Remove-Item -Recurse -Force $Tmp }
New-Item -ItemType Directory -Force $Tmp | Out-Null
# Windows' own tar (GNU tar from Git Bash reads "C:" as a remote host).
$Tar = Join-Path $env:SystemRoot "System32\tar.exe"
if (-not (Test-Path $Tar)) { $Tar = "tar" }
& $Tar -xzf $Archive -C $Tmp
if ($LASTEXITCODE -ne 0) { throw "tar failed" }
Move-Item (Join-Path $Tmp "python") $Out
Remove-Item -Recurse -Force $Tmp

$Site = Join-Path $Out "Lib\site-packages"
$Bridges = (Resolve-Path $Bridges).Path
# Dependencies as wheels for this Python, then the bridges package itself (uv does the installing;
# on a computer whose network breaks TLS, set UV_SYSTEM_CERTS=true).
& uv pip install --target $Site --python-version 3.12 --python-platform windows --only-binary :all: `
    "mcp==2.3.0" "dulwich==1.2.21" "pywin32==312"
if ($LASTEXITCODE -ne 0) { throw "uv (dependencies) failed" }
& uv pip install --target $Site --python-version 3.12 --no-deps $Bridges
if ($LASTEXITCODE -ne 0) { throw "uv (bridges) failed" }

# Slim down: things the app never uses.
Get-ChildItem $Out -Recurse -File -Filter "*.pdb" | Remove-Item -Force
foreach ($d in "include", "libs", "Lib\test", "Lib\idlelib", "Lib\tkinter", "tcl", "Scripts") {
    $p = Join-Path $Out $d
    if (Test-Path $p) { Remove-Item -Recurse -Force $p }
}
Get-ChildItem $Out -Recurse -Directory -Filter "__pycache__" | Remove-Item -Recurse -Force

$Python = Join-Path $Out "python.exe"
& python (Join-Path $PSScriptRoot "smoke_keeper.py") $Python
if ($LASTEXITCODE -ne 0) { throw "smoke test failed" }
Write-Host "Bundled Python ready: $Python"
