# Runs install.ps1 for real against a release served from this computer, in clean profile folders, in Windows
# PowerShell and PowerShell 7, as `irm … | iex` and as a file. The setup.exe is a stand-in that this script
# compiles, so nothing is installed for the person who runs it. Needs Python.
#
#   powershell -ExecutionPolicy Bypass -File scripts/test-installers.ps1
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$work = (New-Item -ItemType Directory (Join-Path $env:TEMP "nb-installer-test-$PID")).FullName
$version = (Get-Content "$root\releases\manifest.json" -Raw | ConvertFrom-Json).latest.stable
$release = (New-Item -ItemType Directory "$work\www\download\v$version").FullName
$server = $null
$sleeper = $null

function Failed($what) {
  Write-Host "--- output of the last run:"
  Write-Host $script:output
  throw "FAIL: $what"
}

# A stand-in installer: as setup.exe it puts copies of itself where it is told to, under the names of NB Code.
# As one of those it waits or notes that it was started. Its ProductVersion is what a real one would say.
function New-Setup($path, $says) {
  Add-Type -OutputAssembly $path -OutputType ConsoleApplication -TypeDefinition @"
using System; using System.IO; using System.Reflection;
[assembly: AssemblyInformationalVersion("$says")]
class Setup {
  static int Main(string[] args) {
    string me = Assembly.GetExecutingAssembly().Location, name = Path.GetFileNameWithoutExtension(me);
    if (name == "nb-code-desktop" || name == "nbd") {
      if (args.Length > 0) System.Threading.Thread.Sleep(600000);
      else File.AppendAllText(Path.Combine(Environment.GetEnvironmentVariable("USERPROFILE"), "started"), "started\n");
      return 0;
    }
    string line = Environment.CommandLine;
    int at = line.IndexOf("/D=");
    string dir = at < 0 ? Path.Combine(Environment.GetEnvironmentVariable("LOCALAPPDATA"), "NB Code") : line.Substring(at + 3).Trim();
    Directory.CreateDirectory(dir);
    File.Copy(me, Path.Combine(dir, "nb-code-desktop.exe"), true);
    File.Copy(me, Path.Combine(dir, "nbd.exe"), true);
    File.Copy(me, Path.Combine(dir, "blood-browser.exe"), true);
    return 0;
  }
}
"@
}

# Every file under a case, with its content: equal means nothing was left behind. PowerShell keeps caches of its
# own in a Microsoft folder of the profile.
function Snapshot {
  (Get-ChildItem -Recurse -Force $script:home_ | Where-Object { $_.FullName -notmatch '\\local\\Microsoft(\\|$)' } | Sort-Object FullName |
    ForEach-Object { "$($_.FullName) $(if (!$_.PSIsContainer) { (Get-FileHash $_.FullName).Hash })" }) -join "`n"
}

function New-Home($name) {
  $script:home_ = "$work\case-$name"
  Remove-Item -Recurse -Force $script:home_ -ErrorAction SilentlyContinue
  # Every profile has these AppData folders; PowerShell would make them.
  New-Item -ItemType Directory "$script:home_\profile\.nb-code", "$script:home_\profile\AppData\Roaming", "$script:home_\profile\AppData\Local", "$script:home_\local", "$script:home_\tmp" | Out-Null
  Set-Content "$script:home_\profile\.nb-code\nb-code.sqlite" 'a conversation'
  # With a space, as `/D=` has to cope with it.
  $script:apps = "$script:home_\app dir"
}

# Runs the installer in a shell of its own, with the clean folders as its profile.
function Install($extra = @{}) {
  $set = @{
    USERPROFILE = "$script:home_\profile"; LOCALAPPDATA = "$script:home_\local"
    TEMP = "$script:home_\tmp"; TMP = "$script:home_\tmp"; NB_CODE_APP_DIR = $script:apps; NB_CODE_START = $null
  }
  foreach ($key in $extra.Keys) { $set[$key] = $extra[$key] }
  $before = @{}
  foreach ($key in $set.Keys) {
    $before[$key] = [Environment]::GetEnvironmentVariable($key)
    [Environment]::SetEnvironmentVariable($key, $set[$key])
  }
  $command = if ($script:how -eq 'iex') { "irm '$base/download/v$version/install.ps1' | iex" } else { "& '$release\install.ps1'" }
  $ErrorActionPreference = 'Continue'
  $script:output = (& $script:shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command $command 2>&1 | Out-String -Width 500)
  $script:status = $LASTEXITCODE
  foreach ($key in $before.Keys) { [Environment]::SetEnvironmentVariable($key, $before[$key]) }
}

# PowerShell colours long messages, breaks them where it likes and puts `|` in front of the lines.
function Said($words) { ($script:output -replace "$([char]27)\[[0-9;]*m" -replace '(?m)^\s*\|' -replace '\s') -like "*$($words -replace '\s')*" }

function Installed-Version { (Get-Item -LiteralPath "$script:apps\nb-code-desktop.exe").VersionInfo.ProductVersion }

function Refuses($says, $extra = @{}) {
  $before = Snapshot
  Install $extra
  if ($script:status -eq 0) { Failed "it did not refuse ($says)" }
  if (!(Said $says)) { Failed "the refusal does not say '$says'" }
  $after = Snapshot
  if ($after -ne $before) { Failed "the refusal left something behind: $(Compare-Object ($before -split "`n") ($after -split "`n") | Out-String -Width 500)" }
}

function No-Leftovers {
  if (Get-ChildItem -Force "$script:home_\tmp" -Filter 'nb-code-install-*') { Failed 'temporary files are left' }
  if ((Get-Content "$script:home_\profile\.nb-code\nb-code.sqlite") -ne 'a conversation' -or
      @(Get-ChildItem -Force "$script:home_\profile\.nb-code").Count -ne 1) { Failed '~/.nb-code was touched' }
}

try {
  New-Setup "$work\good.exe" $version
  New-Setup "$work\old.exe" '0.1.0'
  New-Setup "$work\newer.exe" '999.0.0'
  New-Setup "$work\beta.exe" "$version-beta.1"
  Copy-Item "$work\good.exe" "$release\NB-Code-windows-x64-setup.exe"
  # The other files of a release, as far as package-release.py asks.
  Set-Content "$work\others.py" @'
import io, plistlib, sys, tarfile
from pathlib import Path
folder, version = Path(sys.argv[1]), sys.argv[2]
def packed(path, name, data):
    with tarfile.open(path, "w:gz") as archive:
        info = tarfile.TarInfo(name)
        info.size = len(data)
        archive.addfile(info, io.BytesIO(data))
packed(folder / "NB-Code-macos-arm64.tar.gz", "NB Code.app/Contents/Info.plist", plistlib.dumps({"CFBundleShortVersionString": version}))
packed(folder / "control.tar.gz", "control", f"Version: {version}\n".encode())
data = (folder / "control.tar.gz").read_bytes()
(folder / "control.tar.gz").unlink()
header = f"{'control.tar.gz':<16}{0:<12}{0:<6}{0:<6}{100644:<8}{len(data):<10}`\n".encode()
(folder / "NB-Code-linux-x64.deb").write_bytes(b"!<arch>\n" + header + data + b"\n" * (len(data) % 2))
(folder / "NB-Code-linux-x64.AppImage").write_bytes(b"app image")
(folder / "NB-Code-macos-arm64.dmg").write_bytes(b"disk image")
'@
  python -I "$work\others.py" $release $version
  $server = Start-Process python -ArgumentList '-I', "`"$root\scripts\installer-test-server.py`"", "`"$work\www`"", "`"$work\port`"", "`"$work\requests`"" -PassThru -WindowStyle Hidden
  for ($n = 0; $n -lt 100 -and !(Test-Path "$work\port"); $n++) { Start-Sleep -Milliseconds 100 }
  $base = "http://127.0.0.1:$(Get-Content "$work\port")"
  Set-Content "$work\requests" $null
  python -I "$root\scripts\package-release.py" $version $release --releases "$base/download" | Out-Null
  if ($LASTEXITCODE -ne 0) { Failed 'filling the release' }
  $script_ = "$release\install.ps1"
  $filled = [IO.File]::ReadAllText($script_)
  $good = "$work\good.exe"
  $browserSum = (Get-FileHash $good).Hash
  $filled = $filled -replace '(?m)^  \$browserHash = .*', "  `$browserHash = '$browserSum'"
  [IO.File]::WriteAllText($script_, $filled)
  $served = "$release\NB-Code-windows-x64-setup.exe"

  $shells = @('powershell', 'pwsh' | Where-Object { Get-Command $_ -ErrorAction SilentlyContinue })
  foreach ($script:shell in $shells) {
    foreach ($script:how in 'iex', 'file') {
      Write-Host "=== $script:shell, $script:how, NB Code $version"

      New-Home 'fresh'
      Install @{ NB_CODE_START = '1' }
      if ($script:status -ne 0 -or (Installed-Version) -ne $version) { Failed 'the fresh install' }
      Start-Sleep 2
      if (!(Test-Path "$script:home_\profile\started")) { Failed 'NB_CODE_START did not start the app' }
      No-Leftovers
      Write-Host 'ok   fresh install into a folder with a space, and started'

      New-Home 'wrong-browser'
      $wrong = (Get-FileHash "$work\old.exe").Hash
      [IO.File]::WriteAllText($script_, $filled.Replace($browserSum, $wrong))
      Install @{ NB_CODE_START = '1' }
      if ($script:status -eq 0 -or !(Said 'NB Browser does not match')) { Failed 'a different NB Browser' }
      if (Test-Path "$script:home_\profile\started") { Failed 'started with a different NB Browser' }
      [IO.File]::WriteAllText($script_, $filled)
      Remove-Item "$script:apps\blood-browser.exe"
      Refuses 'NB Browser is missing' @{ NB_CODE_START = '1' }
      Write-Host 'ok   a different or missing NB Browser is refused'

      New-Home 'default'
      Install @{ NB_CODE_APP_DIR = $null }
      if ($script:status -ne 0 -or !(Test-Path "$script:home_\local\NB Code\nb-code-desktop.exe")) { Failed 'the install into the usual folder' }
      Write-Host 'ok   the usual folder'

      New-Home 'update'
      New-Item -ItemType Directory $script:apps | Out-Null
      Copy-Item "$work\old.exe" "$script:apps\nb-code-desktop.exe"
      Install
      if ($script:status -ne 0 -or (Installed-Version) -ne $version) { Failed 'the update' }
      No-Leftovers
      $asked = @(Get-Content "$work\requests").Count
      $before = Snapshot
      Install
      if ($script:status -ne 0 -or (Snapshot) -ne $before -or !(Said 'installed already')) { Failed 'running it again' }
      Copy-Item "$work\newer.exe" "$script:apps\nb-code-desktop.exe" -Force
      $before = Snapshot
      Install
      if ($script:status -ne 0 -or (Snapshot) -ne $before) { Failed 'a newer install was changed' }
      $here = if ($script:how -eq 'iex') { 1 } else { 0 }
      if (@(Get-Content "$work\requests").Count - $asked -ne 2 * $here) { Failed 'it downloaded the installer although nothing was to do' }
      Write-Host 'ok   update from 0.1.0, then nothing to do, a newer one stays'
      Copy-Item "$work\beta.exe" "$script:apps\nb-code-desktop.exe" -Force
      Install
      if ($script:status -ne 0 -or (Installed-Version) -ne $version) { Failed 'the beta of this version stayed' }
      Write-Host 'ok   a beta makes way for its release'

      New-Home 'brackets'
      $script:apps = "$script:home_\Apps [x64]"
      Install
      if ($script:status -ne 0 -or (Installed-Version) -ne $version) { Failed 'the install into a folder with square brackets' }
      Install
      if ($script:status -ne 0 -or !(Said 'installed already')) { Failed 'running it again there' }
      Write-Host 'ok   a folder with square brackets'

      New-Home 'running'
      New-Item -ItemType Directory $script:apps | Out-Null
      Copy-Item "$work\old.exe" "$script:apps\nbd.exe"
      $sleeper = Start-Process "$script:apps\nbd.exe" -ArgumentList 'wait' -PassThru -WindowStyle Hidden
      Start-Sleep 1
      Refuses 'it is running'
      if (!(Said "Stop-Process -Id $($sleeper.Id)")) { Failed 'it does not name the process' }
      Stop-Process -Id $sleeper.Id -Force
      $sleeper.WaitForExit()
      $sleeper = $null
      Write-Host 'ok   refuses while NB Code runs'

      foreach ($state in 'fresh', 'update') {
        New-Home "bad-$state"
        if ($state -eq 'update') {
          New-Item -ItemType Directory $script:apps | Out-Null
          Copy-Item "$work\old.exe" "$script:apps\nb-code-desktop.exe"
        }
        Copy-Item "$work\newer.exe" $served -Force
        Refuses 'does not match the checksum'
        Copy-Item $good $served -Force

        Set-Content "$served.cut" $null
        Install
        # Windows PowerShell 5.1 may take half a file for a whole one; the checksum then decides.
        if ($script:status -eq 0 -or $script:output -notmatch 'download') { Failed 'a cut-off download' }
        if (Test-Path "$script:apps\nbd.exe") { Failed 'a cut-off download installed something' }
        No-Leftovers
        Remove-Item "$served.cut"

        Move-Item $served "$work\away"
        Refuses 'the download failed'
        Move-Item "$work\away" $served

        [IO.File]::WriteAllText($script_, $filled.Replace("$base/download/v$version/NB-Code", "http://127.0.0.1:9/NB-Code"))
        if ($script:how -eq 'file') { Refuses 'the download failed' }
        [IO.File]::WriteAllText($script_, $filled)
      }
      Write-Host 'ok   wrong checksum, cut-off download, missing file, no network: nothing left, old app kept'

      New-Home 'system'
      Refuses 'no download for Windows on ARM64' @{ PROCESSOR_ARCHITECTURE = 'ARM64'; PROCESSOR_ARCHITEW6432 = $null }
      Refuses 'no download for Windows on x86' @{ PROCESSOR_ARCHITECTURE = 'x86'; PROCESSOR_ARCHITEW6432 = $null }
      # Windows sets OS again for a new shell, so this one is asked in place.
      $command = "`$env:OS = 'Unix'; & '$script_'"
      $ErrorActionPreference = 'Continue'
      $script:output = (& $script:shell -NoProfile -ExecutionPolicy Bypass -Command $command 2>&1 | Out-String -Width 500)
      $ErrorActionPreference = 'Stop'
      if (!(Said 'this is for Windows')) { Failed 'another system' }
      Write-Host 'ok   unknown systems are told why'
    }

    # Every place where the download of the script itself can break off, run like `irm … | iex` would.
    New-Home 'cut'
    Set-Content "$work\cut.ps1" @'
param($script)
$text = [IO.File]::ReadAllText($script).TrimEnd()
$last = $text.LastIndexOf("`n") + 1
$lengths = @(1..[int]($last / 23) | ForEach-Object { $_ * 23 }) + @($last..($text.Length - 1))
foreach ($length in $lengths) { try { Invoke-Expression $text.Substring(0, $length) *> $null } catch { } }
'@
    $asked = @(Get-Content "$work\requests").Count
    $env:NB_CODE_APP_DIR = $script:apps
    & $script:shell -NoProfile -ExecutionPolicy Bypass -File "$work\cut.ps1" $script_ 2>&1 | Out-Null
    $env:NB_CODE_APP_DIR = $null
    if ((Test-Path $script:apps) -or @(Get-Content "$work\requests").Count -ne $asked) { Failed 'half a script did something' }
    Write-Host 'ok   half a download of the script runs nothing'
  }
  if ($shells -contains 'pwsh') { 'All installer checks passed.' }
  else { 'The checks passed in Windows PowerShell. PowerShell 7 was SKIPPED: this computer has no pwsh.' }
} finally {
  if ($sleeper) { Stop-Process -Id $sleeper.Id -Force -ErrorAction SilentlyContinue }
  if ($server) { Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue }
  Start-Sleep 1
  Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
