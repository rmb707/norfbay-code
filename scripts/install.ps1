# Installs or updates NB Code on Windows 10 and 11 (x64), for you alone and without administrator rights.
# Your conversations and settings in %USERPROFILE%\.nb-code stay as they are. The installer it runs is not
# signed: it is checked against the checksum below.
#
#   irm https://github.com/rmb707/norfbay-code/releases/latest/download/install.ps1 | iex
#
# Set $env:NB_CODE_APP_DIR first to install into another folder, or $env:NB_CODE_START = '1' to open NB Code
# afterwards. scripts/package-release.py writes the version and checksum of a release into this file. All of
# it is in one function that the last line calls, between braces, so half a download runs nothing.
function Install-NBCode {
  param([string]$AppDir, [switch]$Start)
  $ErrorActionPreference = 'Stop'
  # The progress bar of Windows PowerShell makes a download many times slower.
  $ProgressPreference = 'SilentlyContinue'

  $version = '@VERSION@'
  $url = '@RELEASES@/v@VERSION@/NB-Code-windows-x64-setup.exe'
  $want = '@SHA256_WINDOWS@'
  $browserHash = '@SHA256_BROWSER_WINDOWS@'
  $no = 'NB Code was not installed:'

  if ($version.StartsWith('@')) { throw "$no this is the template. Use the install.ps1 of a release." }
  if ($env:OS -ne 'Windows_NT') {
    throw "$no this is for Windows. On macOS and Linux: curl -fsSL https://github.com/rmb707/norfbay-code/releases/latest/download/install.sh | sh"
  }
  if ([Environment]::OSVersion.Version.Major -lt 10) { throw "$no it needs Windows 10 or newer." }
  $cpu = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
  if ($cpu -ne 'AMD64') { throw "$no there is no download for Windows on $cpu yet." }

  $known = (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\NB Code' -ErrorAction SilentlyContinue).InstallLocation
  $dir = if ($AppDir) { $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($AppDir) }
    elseif ($known) { $known.Trim('"') }
    else { Join-Path $env:LOCALAPPDATA 'NB Code' }
  $dir = $dir.TrimEnd('\')
  $app = Join-Path $dir 'nb-code-desktop.exe'

  # Not Get-FileHash: Windows PowerShell can't load it when it was started from PowerShell 7.
  function Get-Checksum($file) {
    $stream = [IO.File]::OpenRead($file)
    $hash = [Security.Cryptography.SHA256]::Create()
    try { [BitConverter]::ToString($hash.ComputeHash($stream)) -replace '-' }
    finally { $stream.Dispose(); $hash.Dispose() }
  }
  function Confirm-Browser {
    $browser = Join-Path $dir 'blood-browser.exe'
    if ($browserHash -or (Test-Path -LiteralPath $browser)) {
      if (!(Test-Path -LiteralPath $browser -PathType Leaf)) { throw "$no NB Browser is missing." }
      if ((Get-Checksum $browser) -ne $browserHash) { throw "$no NB Browser does not match the checksum of the release." }
    }
  }

  $have = if (Test-Path -LiteralPath $app) { (Get-Item -LiteralPath $app).VersionInfo.ProductVersion }
  # A newer one stays. A beta makes way for the release with the same number.
  if ($have) {
    $old = [version]($have -replace '-.*')
    $new = [version]($version -replace '-.*')
    if ($old -gt $new -or ($old -eq $new -and ($have -eq $version -or $have -notmatch '-'))) {
      if ($have -eq $version) { Confirm-Browser }
      Write-Host "NB Code $have is installed already in $dir. Nothing was changed."
      if ($Start) { Start-Process $app }
      return
    }
  }
  # The installer would end it without asking, and with it the agents at work.
  $running = @(Get-Process nb-code-desktop, nbd -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -and $_.Path.StartsWith("$dir\", [StringComparison]::OrdinalIgnoreCase) })
  if ($running) {
    throw "$no it is running. Quit NB Code, end its server with 'Stop-Process -Id $($running.Id -join ',')' (that stops agents at work), and run this again."
  }

  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
  $tmp = Join-Path ([IO.Path]::GetTempPath()) "nb-code-install-$PID-$(Get-Random)"
  New-Item -ItemType Directory $tmp | Out-Null
  try {
    $setup = Join-Path $tmp 'NB-Code-setup.exe'
    Write-Host "Downloading NB Code $version..."
    try { Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $setup }
    catch { throw "$no the download failed ($($_.Exception.Message)). Check your connection and run this again." }

    $got = Get-Checksum $setup
    if ($got -ne $want) { throw "$no the download does not match the checksum of the release. Try again later." }

    # /D has to be last and without quotes, also for a folder with spaces.
    $arguments = if ($AppDir) { "/S /D=$dir" } else { '/S' }
    $installer = Start-Process $setup -ArgumentList $arguments -PassThru
    # Without this Windows forgets the exit code.
    $null = $installer.Handle
    $installer.WaitForExit()
    if ($installer.ExitCode -ne 0) { throw "$no the installer ended with code $($installer.ExitCode)." }
    if (!(Test-Path -LiteralPath $app)) { throw "$no the installer ran, but NB Code is not in $dir." }
    Confirm-Browser
  } finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
  }

  Write-Host "NB Code $version is in $dir. Open it from the Start menu."
  if ($Start) { Start-Process $app }
}

& { Install-NBCode -AppDir $env:NB_CODE_APP_DIR -Start:($env:NB_CODE_START -eq '1') }
