param(
    [Parameter(Mandatory = $true)][string]$Prefix,
    [string]$Programs = [Environment]::GetFolderPath('Programs')
)

$ErrorActionPreference = 'Stop'
$Prefix = (Resolve-Path -LiteralPath $Prefix).Path
$executable = (Resolve-Path -LiteralPath (Join-Path $Prefix 'bin\jmail.exe')).Path
$icon = Join-Path $Prefix 'jmail.ico'
Copy-Item -LiteralPath (Join-Path $PSScriptRoot '..\data\icons\jmail.ico') -Destination $icon

New-Item -ItemType Directory -Path $Programs -Force | Out-Null
$shell = New-Object -ComObject WScript.Shell
$shortcut = $shell.CreateShortcut((Join-Path $Programs 'Jmail.lnk'))
$shortcut.TargetPath = $executable
$shortcut.WorkingDirectory = Split-Path -Parent $executable
$shortcut.IconLocation = "$icon,0"
$shortcut.Save()
