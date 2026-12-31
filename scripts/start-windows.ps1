# Installs a finished installer as a person does, starts the app, and waits
# until its window and its server have a page.
# Then it is killed while it opens, see kill_opening.py: $env:SERVER_ENDS is what
# the app promises. Usage: start-windows.ps1 <setup.exe>, with $env:PRODUCT the app's name
$ErrorActionPreference = "Stop"
$setup = Get-Item $args[0]
$run = Start-Process -FilePath $setup.FullName -ArgumentList "/S" -Wait -PassThru
if ($run.ExitCode -ne 0) { throw "The installer ended with $($run.ExitCode)" }
$place = Get-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*" |
  Where-Object DisplayName -eq $env:PRODUCT | Select-Object -First 1 -ExpandProperty InstallLocation
$program = Get-ChildItem -Path $place.Trim('"') -Filter *.exe | Where-Object Name -ne "uninstall.exe"
$app = Start-Process -FilePath $program.FullName -PassThru
function Show-Logs {
  Get-ChildItem $env:APPDATA, $env:LOCALAPPDATA -Recurse -Filter *.log -ErrorAction SilentlyContinue |
    Where-Object { $_.LastWriteTime -gt $app.StartTime -and $_.Length -and $_.FullName -notlike "*\EBWebView\*" } | # The web view's are not text.
    ForEach-Object { "== $($_.FullName)"; Get-Content $_.FullName -Tail 200 -ErrorAction SilentlyContinue }
}
$said = "It ended, or has no page after two minutes."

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
  $ports = @(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue |
    Where-Object { $_.OwningProcess -in $family } | ForEach-Object LocalPort | Sort-Object -Unique)
  $answer = (python "$PSScriptRoot/ask_page.py" @ports) -join "`n"
  if ($LASTEXITCODE -eq 1) { $said = $answer; break }
  if ($LASTEXITCODE -ne 0) { continue }
  Start-Sleep 5 # Long enough for the app or its server to end again.
  $again = (python "$PSScriptRoot/ask_page.py" @ports) -join "`n"
  if ($LASTEXITCODE -ne 0) { $said = "It had a page, but not 5 seconds later. $again"; break }
  if ($app.HasExited) { $said = "It ended."; break }
  Stop-Process -Id $app.Id
  "$($setup.Name) on $((Get-CimInstance Win32_OperatingSystem).Caption): it runs. $answer"
  # Not $place: that can have a short name in it, like RUNNER~1, and no process says so.
  python "$PSScriptRoot/kill_opening.py" $program.FullName $program.DirectoryName $env:SERVER_ENDS
  $code = $LASTEXITCODE
  if ($code -ne 0) { Show-Logs }
  exit $code
}
Show-Logs
"::error::$($setup.Name): it does not run. $said"
exit 1
