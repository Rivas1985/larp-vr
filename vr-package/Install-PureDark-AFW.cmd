@echo off
setlocal EnableExtensions DisableDelayedExpansion
set "AFW_DIR=%~dp0"
echo This installs only PDAFWPlugin.dll from PureDark's public UEVR beta 6 release.
echo Both the download and the plugin are checked against pinned SHA-256 hashes.
echo Existing files are preserved.
powershell.exe -NoLogo -NoProfile -Command ^
  "$ErrorActionPreference='Stop';function Get-AfwHash([byte[]]$data){[BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($data)).Replace('-','')};" ^
  "$dest=Join-Path $env:AFW_DIR 'PDAFWPlugin.dll';" ^
  "$nlDir=Join-Path $env:AFW_DIR 'nonlinear';" ^
  "$nlDest=Join-Path $nlDir 'PDAFWPlugin.dll';" ^
  "$expected='5F3CFC38903AC438241A3C47CB4BC3AC329CB39B056E33A63C20045FE15336F9';" ^
  "if(Test-Path -LiteralPath $dest){if((Get-AfwHash ([IO.File]::ReadAllBytes($dest))) -eq $expected){if((Test-Path -LiteralPath $nlDir) -and -not (Test-Path -LiteralPath $nlDest)){Copy-Item -LiteralPath $dest -Destination $nlDest;Write-Host 'Copied verified PDAFWPlugin.dll into nonlinear\.'}else{Write-Host 'Already installed.'};exit 0};throw 'A different DLL already exists. Back it up and move it first.'};" ^
  "Add-Type -AssemblyName System.IO.Compression;" ^
  "[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12;" ^
  "$url='https://github.com/PureDark/UEVR/releases/download/UEVR_AFW_v1.0-beta.6/UEVR-nightly_AFW_v1.0-beta.6.zip';" ^
  "$client=New-Object Net.WebClient; $client.Headers['User-Agent']='LarpCityVR-AFW-Setup';" ^
  "$bytes=$client.DownloadData($url);$client.Dispose();" ^
  "$stream=[IO.MemoryStream]::new($bytes);" ^
  "if((Get-AfwHash $bytes) -ne 'C5EB5D3F6C356D20D817849C0CF5CC95356ED03AA99100B6237DBB3081DBBE2C'){throw 'Archive checksum mismatch'};" ^
  "$stream.Position=0; $zip=[IO.Compression.ZipArchive]::new($stream); $dll=[IO.MemoryStream]::new();" ^
  "$zip.GetEntry('PDAFWPlugin.dll').Open().CopyTo($dll);$zip.Dispose(); $dll.Position=0;" ^
  "if((Get-AfwHash ($dll.ToArray())) -ne $expected){throw 'Plugin checksum mismatch'};" ^
  "$file=[IO.File]::Open($dest,[IO.FileMode]::CreateNew);try{$dll.WriteTo($file)}finally{$file.Dispose();$dll.Dispose()};" ^
  "if(Test-Path -LiteralPath $nlDir){Copy-Item -LiteralPath $dest -Destination $nlDest -Force;Write-Host 'Copied verified PDAFWPlugin.dll into nonlinear\.'};" ^
  "Write-Host 'Verified and installed. Start Launch-VR.cmd.'"
if errorlevel 1 (
    echo Installation failed. See VR-README.md for manual setup.
    if /i not "%~1"=="--no-pause" pause
    exit /b 1
)
if /i not "%~1"=="--no-pause" pause
exit /b 0
