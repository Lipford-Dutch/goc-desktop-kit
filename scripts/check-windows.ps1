# Installs $env:EXE for this user into $env:TARGET, checks it, and prints what
# Windows was told about it.
$ErrorActionPreference = "Stop"

function Describe-Signature($path) {
  $sig = Get-AuthenticodeSignature -FilePath $path
  "signature $(Split-Path -Leaf $path): $($sig.Status) $($sig.SignerCertificate.Subject)"
}

$sig = Get-AuthenticodeSignature -FilePath $env:EXE
if ($env:SIGNED -eq "true" -and $sig.Status -ne "Valid") {
  throw "The installer's signature is $($sig.Status): $($sig.StatusMessage)"
}
"signature installer: $($sig.Status) $($sig.SignerCertificate.Subject)"

# /D must be last and is never quoted.
$run = Start-Process -FilePath $env:EXE -ArgumentList "/S", "/D=$($env:TARGET)" -Wait -PassThru
if ($run.ExitCode -ne 0) { throw "The installer ended with $($run.ExitCode)" }

$programs = @(Get-ChildItem -Path $env:TARGET -Filter *.exe | Where-Object Name -ne "uninstall.exe")
if ($programs.Count -ne 1) { throw "Expected one program, found $($programs.Count)" }
$version = $programs[0].VersionInfo.ProductVersion
if ($env:VERSION -and $version -ne $env:VERSION) {
  throw "$($programs[0].Name) is version $version, not $($env:VERSION)"
}
Describe-Signature $programs[0].FullName

# Where updates find the installed app: these names must never change.
$key = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*"
Get-ItemProperty $key |
  Where-Object { "$($_.InstallLocation)".Trim('"') -eq $env:TARGET } |
  ForEach-Object {
    "registry key: $($_.PSChildName)"
    "display name: $($_.DisplayName)"
    "publisher: $($_.Publisher)"
  }
Get-ChildItem "$env:APPDATA\Microsoft\Windows\Start Menu\Programs" -Recurse -Filter *.lnk |
  Where-Object { (New-Object -ComObject WScript.Shell).CreateShortcut($_.FullName).TargetPath -like "$($env:TARGET)\*" } |
  ForEach-Object { "start menu: $($_.Name)" }
