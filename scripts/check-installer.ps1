# Installs NB Code on Windows, updates and removes it while it runs: the app and its own daemon have to end, and a daemon in
# another folder has to go on. It opens no window that needs an answer, and stops if NB Code is installed here already.
#   powershell -ExecutionPolicy Bypass -File scripts/check-installer.ps1 <setup.exe>
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
$app = Join-Path $env:LOCALAPPDATA 'NB Code'
$data = Join-Path $env:LOCALAPPDATA 'com.norfbay.nbcode'
if ((Test-Path $app) -or (Test-Path "$data\*")) { throw 'NB Code is on this computer already, so nothing was tried.' }
$try = (New-Item -ItemType Directory (Join-Path $env:TEMP "nb-installer-$PID")).FullName
# Windows needs half a minute for every program that it has to close by itself.
$most = 25

Add-Type -Namespace Nb -Name Window -MemberDefinition @'
[DllImport("user32", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string kind, string title);
[DllImport("user32")] public static extern bool IsWindowVisible(IntPtr window);
[DllImport("user32")] public static extern bool PostMessage(IntPtr window, uint message, IntPtr w, IntPtr l);
'@

function Own { @(Get-Process nbd, nb-code-desktop -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$app\*" }) }
function Answers($port) { try { (Invoke-WebRequest -UseBasicParsing -TimeoutSec 2 "http://127.0.0.1:$port/api/health").StatusCode -eq 200 } catch { $false } }
function Wait-For($what, $seconds, $done) {
  $time = [Diagnostics.Stopwatch]::StartNew()
  while (!(& $done)) {
    if ($time.Elapsed.TotalSeconds -gt $seconds) { throw "$what took more than $seconds seconds. Still there: $((Own | ForEach-Object Name) -join ', ')" }
    Start-Sleep -Milliseconds 200
  }
  "ok   $what ($([math]::Round($time.Elapsed.TotalSeconds)) s)"
}
function App-Window { [Nb.Window]::FindWindow('Tauri Window', "NB Code $([char]0x2014) NorfBay Code") }
function Start-App {
  if ($env:NB_BROWSER_PROGRAM) {
    $expected = (Get-FileHash -LiteralPath $env:NB_BROWSER_PROGRAM).Hash
    if ((Get-FileHash -LiteralPath "$app\blood-browser.exe").Hash -ne $expected) { throw 'NB Browser differs from the checked program.' }
  }
  $env:NB_CODE_HOME = "$try\home"; $env:NB_CODE_PORT = '7431'
  # Whoever sets this for all programs would steer the window, and it holds the access key.
  $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = '--remote-debugging-port=7433'
  Start-Process "$app\nb-code-desktop.exe"
  Wait-For 'the app starts its daemon' 60 { (Answers 7431) -and (Own).Count -ge 2 }
  Wait-For 'the app shows its page' 60 { Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -like '*--type=renderer*' -and $_.CommandLine -like "*$data*" } }
  if (Get-NetTCPConnection -State Listen -LocalPort 7433 -ErrorAction SilentlyContinue) { throw 'Other programs can steer the window.' }
}

$other = $null
try {
  $installer = Start-Process $Setup '/S' -PassThru
  Wait-For 'installing' 120 { $installer.HasExited -and (Test-Path "$app\nbd.exe") }
  Start-App
  New-Item -ItemType Directory "$try\other" | Out-Null
  Copy-Item "$app\nbd.exe" "$try\other"
  $env:NB_CODE_HOME = "$try\other\home"; $env:NB_CODE_BIND = '127.0.0.1:7432'
  $other = Start-Process "$try\other\nbd.exe" -PassThru -WindowStyle Hidden
  Remove-Item Env:NB_CODE_BIND
  Wait-For 'another daemon starts' 30 { Answers 7432 }

  $before = (Own).Id
  $installer = Start-Process $Setup '/S' -PassThru
  # Without this Windows forgets the exit code.
  $installer.Handle | Out-Null
  Wait-For 'updating while it runs' $most { $installer.HasExited }
  if ($installer.ExitCode -ne 0 -or (Own | Where-Object { $_.Id -in $before })) { throw 'The update left the old programs running.' }
  if (!(Answers 7432)) { throw 'The update ended a daemon that is not its own.' }

  Start-App
  Wait-For 'the window opens' 20 { [Nb.Window]::IsWindowVisible((App-Window)) }
  $window = App-Window
  [Nb.Window]::PostMessage($window, 0x10, 0, 0) | Out-Null # WM_CLOSE
  Wait-For 'closing the window leaves the app in the tray' 10 { ![Nb.Window]::IsWindowVisible($window) }
  if ((Own).Count -ne 2) { throw 'The app ended with its window.' }
  Start-Process "$app\uninstall.exe" '/S'
  Wait-For 'removing while it runs' $most { !(Test-Path $app) -and !(Own) }
  if (!(Answers 7432)) { throw 'Removing it ended a daemon that is not its own.' }
  if (!(Test-Path "$try\home\access-key.json")) { throw "The person's own data is gone." }
  'ok   the other daemon still runs, and the data is still there'
} finally {
  Own | Stop-Process -Force
  if ($other) { Stop-Process -Id $other.Id -Force -ErrorAction SilentlyContinue }
  if (Test-Path "$app\uninstall.exe") { Start-Process "$app\uninstall.exe" '/S'; Start-Sleep 5 }
  # The web view needs a moment to let go of its files.
  for ($n = 0; $n -lt 10 -and ((Test-Path $try) -or (Test-Path $data)); $n++) {
    Start-Sleep 1
    Remove-Item -Recurse -Force $try, $data -ErrorAction SilentlyContinue
  }
}
