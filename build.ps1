# Builds TinyNotch.exe with the C# compiler that ships with Windows. Nothing to install.
$ErrorActionPreference = 'Stop'
$fw = "$env:WINDIR\Microsoft.NET\Framework64\v4.0.30319"
$wm = "$env:WINDIR\System32\WinMetadata"
$gac = "$env:WINDIR\Microsoft.NET\assembly\GAC_MSIL"

$refs = 'System.Management', 'System.Windows.Forms', 'System.Drawing', 'System.Xaml' | ForEach-Object { "/r:$_.dll" }
$refs += 'WindowsBase', 'PresentationCore', 'PresentationFramework' | ForEach-Object { "/r:$fw\WPF\$_.dll" }
$refs += 'Windows.Foundation', 'Windows.Media', 'Windows.Storage' | ForEach-Object { "/r:$wm\$_.winmd" }
$refs += 'System.Runtime', 'System.Runtime.InteropServices.WindowsRuntime' | ForEach-Object {
    '/r:' + (Get-ChildItem "$gac\$_" -Recurse -Filter "$_.dll" | Select-Object -First 1).FullName
}

& "$fw\csc.exe" /nologo /optimize /target:winexe /platform:x64 "/out:$PSScriptRoot\TinyNotch.exe" `
    "/win32icon:$PSScriptRoot\src\icon.ico" "/win32manifest:$PSScriptRoot\src\app.manifest" "/resource:$PSScriptRoot\src\Ui.xaml,Ui.xaml" $refs "$PSScriptRoot\src\*.cs"
if ($LASTEXITCODE) { throw 'Build failed' }
'Built TinyNotch.exe'
