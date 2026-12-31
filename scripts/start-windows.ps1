# Installs a finished installer as a person does, starts the app, and waits
# until its window's page and its server are there.
# Usage: start-windows.ps1 <setup.exe>, with $env:PRODUCT the app's name
$ErrorActionPreference = "Stop"
$setup = Get-Item $args[0]
$run = Start-Process -FilePath $setup.FullName -ArgumentList "/S" -Wait -PassThru
if ($run.ExitCode -ne 0) { throw "The installer ended with $($run.ExitCode)" }
$place = Get-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*" |
  Where-Object DisplayName -eq $env:PRODUCT | Select-Object -First 1 -ExpandProperty InstallLocation
$program = Get-ChildItem -Path $place.Trim('"') -Filter *.exe | Where-Object Name -ne "uninstall.exe"
$app = Start-Process -FilePath $program.FullName -PassThru

for ($i = 0; $i -lt 120 -and -not $app.HasExited; $i++) {
  Start-Sleep 1
  # The app, and every program that it started.
  $all = Get-CimInstance Win32_Process
  $family = @($app.Id)
  do {
    $before = $family.Count
    $family = @($all | Where-Object { $_.ProcessId -in $family -or $_.ParentProcessId -in $family } | ForEach-Object ProcessId)
  } while ($family.Count -gt $before)
  $page = $all | Where-Object { $_.ProcessId -in $family -and $_.Name -eq "msedgewebview2.exe" }
  if (-not $page) { continue }
  $ports = Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue |
    Where-Object { $_.OwningProcess -in $family } | ForEach-Object LocalPort | Sort-Object -Unique
  foreach ($port in $ports) {
    $status = curl.exe -s -o NUL --max-time 30 -w "%{http_code}" "http://127.0.0.1:$port/"
    "port ${port}: $status"
    if ($status -notmatch "^[23]") { continue }
    Start-Sleep 5 # Long enough for the app to end again.
    if ($app.HasExited) { break }
    Stop-Process -Id $app.Id
    "$($setup.Name) runs on $((Get-CimInstance Win32_OperatingSystem).Caption), and its server answers"
    exit 0
  }
}
throw "$($setup.Name) does not run here"
