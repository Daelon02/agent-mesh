$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$version = (Select-String -Path "$root/crates/ui-iced/Cargo.toml" -Pattern '^version = "(\d+\.\d+\.\d+)"$').Matches.Groups[1].Value
if (!$version) { throw 'Expected a numeric release version' }
$nsis = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'NSIS\makensis.exe'
if (!(Test-Path $nsis)) { $nsis = (Get-Command makensis.exe).Source }
New-Item -ItemType Directory -Force -Path "$root/target/installers" | Out-Null
& $nsis /INPUTCHARSET UTF8 /WX /V2 "/DVERSION=$version" "$PSScriptRoot\windows.nsi"
if ($LASTEXITCODE -ne 0) { throw 'NSIS build failed' }
$package = "$root/target/installers/Agent-Mesh-$version-Windows-x64.exe"
Get-FileHash -Algorithm SHA256 -LiteralPath $package
