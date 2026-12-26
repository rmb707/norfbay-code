# Installs, updates or removes NB Code Screen on the Windows PC it runs on. NB Code sends this script and
# $Files (name -> base64) over SSH, so no copy of it lies around on the PC.
#
# The worker may type and click everywhere, so only administrators may change its program and its requests:
# a program without those rights could otherwise use it to get them.
param($Files, [bool]$Remove)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$Name = 'NB Code Screen'
$Identity = [Security.Principal.WindowsIdentity]::GetCurrent()
if (-not ([Security.Principal.WindowsPrincipal]::new($Identity)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw "$($Identity.Name) is not an administrator of this PC. Connect with an account that is."
}
$Programs = [Environment]::GetFolderPath('ProgramFiles')
$InstallRoot = Join-Path $Programs $Name
$DataRoot = Join-Path ([Environment]::GetFolderPath('CommonApplicationData')) $Name
$Base = Join-Path $DataRoot $env:USERNAME
$Icacls = Join-Path ([Environment]::SystemDirectory) 'icacls.exe'
$AdminSid = [Security.Principal.SecurityIdentifier]::new('S-1-5-32-544')
$Python = Join-Path $InstallRoot 'python\python.exe'
$Pythonw = Join-Path $InstallRoot 'python\pythonw.exe'
$Worker = Join-Path $InstallRoot 'nb_screen.py'
$Heartbeat = Join-Path $Base 'heartbeat'

function Assert-NoReparse([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return }
    $pending = [Collections.Generic.Stack[string]]::new()
    $pending.Push($Path)
    while ($pending.Count) {
        # The running worker creates and deletes files meanwhile.
        $item = Get-Item -LiteralPath $pending.Pop() -Force -ErrorAction SilentlyContinue
        if (-not $item) { continue }
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Refusing a link: $($item.FullName)" }
        if ($item.PSIsContainer) {
            foreach ($child in @(Get-ChildItem -LiteralPath $item.FullName -Force -ErrorAction SilentlyContinue)) { $pending.Push($child.FullName) }
        }
    }
}

# The folder gets its rights while it is created. Afterwards would be too late: who opened it before keeps the rights it had.
function New-AdminFolder([string]$Path, [bool]$UsersRead) {
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetAccessRuleProtection($true, $false)
    $acl.SetOwner($AdminSid)
    $flags = [Security.AccessControl.InheritanceFlags]'ContainerInherit,ObjectInherit'
    $rights = @{ 'S-1-5-18' = 'FullControl'; 'S-1-5-32-544' = 'FullControl' }
    if ($UsersRead) { $rights['S-1-5-32-545'] = 'ReadAndExecute' }
    foreach ($sid in $rights.Keys) {
        $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
            [Security.Principal.SecurityIdentifier]::new($sid), $rights[$sid], $flags, 'None', 'Allow'))
    }
    [IO.Directory]::CreateDirectory($Path, $acl) | Out-Null
    # It doesn't complain about a folder that is there already.
    if (-not (Test-AdminFolder $Path)) { throw "Another program created $Path." }
}

# Others can create folders where this one is, but can't make administrators their owner.
function Test-AdminFolder([string]$Path) {
    if ((Get-Item -LiteralPath $Path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) { return $false }
    $acl = Get-Acl -LiteralPath $Path
    $acl.AreAccessRulesProtected -and $acl.GetOwner([Security.Principal.SecurityIdentifier]) -eq $AdminSid
}

# Virus scanners hold new files for a moment. Until they let go, Windows refuses to move or delete the folder.
function Wait-Unused([scriptblock]$Change) {
    $deadline = [datetime]::UtcNow.AddSeconds(30)
    while ($true) {
        try { return & $Change } catch { if ([datetime]::UtcNow -ge $deadline) { throw } }
        Start-Sleep -Milliseconds 250
    }
}

function Remove-Tree([string]$Path) {
    Wait-Unused {
        if (Test-Path -LiteralPath $Path) { Assert-NoReparse $Path; Remove-Item -LiteralPath $Path -Recurse -Force }
    }
}

function Rename-Tree([string]$Path, [string]$To) {
    Wait-Unused { Rename-Item -LiteralPath $Path -NewName (Split-Path $To -Leaf) }
}

function Get-WorkerProcesses {
    @(Get-CimInstance Win32_Process | Where-Object {
        ($_.ExecutablePath -and $_.ExecutablePath.StartsWith("$InstallRoot\", [StringComparison]::OrdinalIgnoreCase)) -or
        ($_.CommandLine -and $_.CommandLine -match [regex]::Escape("$InstallRoot\uia.ps1"))
    })
}

function Stop-Worker {
    Stop-ScheduledTask -TaskName $Name -ErrorAction SilentlyContinue
    $deadline = [datetime]::UtcNow.AddSeconds(30)
    while ($running = @(Get-WorkerProcesses)) {
        if ([datetime]::UtcNow -ge $deadline) { throw 'The running copy did not stop.' }
        foreach ($process in $running) { Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue }
        Start-Sleep -Milliseconds 200
    }
}

function Start-Worker {
    if (Test-Path -LiteralPath $Heartbeat) { Remove-Item -LiteralPath $Heartbeat -Force }
    Start-ScheduledTask -TaskName $Name
    $deadline = [datetime]::UtcNow.AddSeconds(60)
    $reply = $null
    while ([datetime]::UtcNow -lt $deadline) {
        if (Test-Path -LiteralPath $Heartbeat) {
            $reply = '{"op":"ping","timeout":15}' | & $Python -I $Worker call
            $ping = $reply | ConvertFrom-Json
            if ($ping.ok) { return $ping.result }
        }
        Start-Sleep -Milliseconds 250
    }
    throw "It was installed but did not start. $reply Task result: $((Get-ScheduledTaskInfo $Name).LastTaskResult)"
}

# Tries to write to these folders as the signed-in user, without administrator rights.
function Assert-OthersCannotWrite([string[]]$Folders) {
    $probe = "$Name check $([guid]::NewGuid().ToString('N'))"
    $result = Join-Path ([IO.Path]::GetTempPath()) "$probe.json"
    $quoted = ($Folders | ForEach-Object { "`"$_`"" }) -join ' '
    $action = New-ScheduledTaskAction -Execute $Pythonw -Argument "-I `"$InstallRoot\check_install.py`" writes `"$result`" $quoted" -WorkingDirectory $InstallRoot
    $principal = New-ScheduledTaskPrincipal -UserId $Identity.Name -LogonType Interactive -RunLevel Limited
    $settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit (New-TimeSpan -Minutes 1) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
    Register-ScheduledTask -TaskName $probe -Action $action -Principal $principal -Settings $settings -Force | Out-Null
    try {
        Start-ScheduledTask -TaskName $probe
        $deadline = [datetime]::UtcNow.AddSeconds(30)
        while (-not (Test-Path -LiteralPath $result)) {
            if ([datetime]::UtcNow -ge $deadline) { throw 'Could not check who may write to its folders.' }
            Start-Sleep -Milliseconds 100
        }
        $found = Get-Content -LiteralPath $result -Raw | ConvertFrom-Json
        if (-not $found.limited) { throw 'The check of its folders ran with administrator rights, so it proves nothing.' }
        if (@($found.writable).Count) { throw "Programs without administrator rights can write to $($found.writable -join ', ')." }
    } finally {
        Unregister-ScheduledTask -TaskName $probe -Confirm:$false -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $result) { Remove-Item -LiteralPath $result -Force }
    }
}

function Get-Runtime([string]$Target) {
    $manifest = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($Files.'runtime-manifest.json')) | ConvertFrom-Json
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    foreach ($part in @(@('python', $Target), @('pillow', "$Target\Lib\site-packages"))) {
        $wanted = $manifest.($part[0])
        $archive = Join-Path $stage "$($part[0]).zip"
        Invoke-WebRequest -UseBasicParsing -Uri $wanted.url -OutFile $archive -MaximumRedirection 0
        if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $wanted.sha256) { throw "$($wanted.url) is not the expected file." }
        [IO.Compression.ZipFile]::ExtractToDirectory($archive, $part[1])
        Remove-Item -LiteralPath $archive -Force
    }
    foreach ($file in @('python.exe', 'pythonw.exe', 'python312.dll')) {
        $signature = Get-AuthenticodeSignature -LiteralPath (Join-Path $Target $file)
        if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch '(?:^|,\s*)O=Python Software Foundation(?:,|$)') {
            throw "$file is not signed by the Python Software Foundation ($($signature.Status))."
        }
    }
    # Python then looks for modules here only, not in folders of the user.
    [IO.File]::WriteAllLines((Join-Path $Target 'python312._pth'), [string[]]@('python312.zip', '.', '..', 'Lib\site-packages'))
}

Assert-NoReparse $InstallRoot
if ((Test-Path -LiteralPath $DataRoot) -and -not (Test-AdminFolder $DataRoot)) {
    # Its owner could put a link to other files into it while it is being deleted, so it is only moved out of the way.
    Rename-Tree $DataRoot "$DataRoot (not from NB Code) $([guid]::NewGuid().ToString('N'))"
}
if (-not (Test-Path -LiteralPath $DataRoot)) { New-AdminFolder $DataRoot $false }
# One installation at a time. The system lets go of the file when this ends in any way.
$lock = [IO.File]::Open((Join-Path $DataRoot 'install.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
$id = [guid]::NewGuid().ToString('N')
$stage = Join-Path $Programs "$Name new $id"
$old = Join-Path $Programs "$Name old $id"
$stopped = $moved = $false
try {
    # An installation whose connection broke off leaves these behind.
    foreach ($left in @(Get-ChildItem -LiteralPath $Programs -Directory | Where-Object { $_.Name -match "^$Name (new|old) [0-9a-f]{32}$" })) {
        Remove-Tree $left.FullName
    }
    if ($Remove) {
        Stop-Worker
        Unregister-ScheduledTask -TaskName $Name -Confirm:$false -ErrorAction SilentlyContinue
        Remove-Tree $InstallRoot
        return
    }
    if (-not @(Get-Process -Name explorer -IncludeUserName -ErrorAction SilentlyContinue | Where-Object { $_.UserName -eq $Identity.Name })) {
        throw "Sign in to this PC as $($Identity.Name) first. NB Code Screen runs in that session."
    }
    New-AdminFolder $stage $true
    Get-Runtime (Join-Path $stage 'python')
    foreach ($file in $Files.PSObject.Properties) {
        [IO.File]::WriteAllBytes((Join-Path $stage $file.Name), [Convert]::FromBase64String($file.Value))
    }
    # Who owns a file can change its rights.
    & $Icacls $stage /setowner '*S-1-5-32-544' /T /C /Q | Out-Null
    if ($LASTEXITCODE) { throw "Could not make administrators the owner of $stage" }
    & (Join-Path $stage 'python\python.exe') -I (Join-Path $stage 'check_install.py') runtime
    if ($LASTEXITCODE) { throw 'The downloaded Python does not work on this PC.' }
    foreach ($folder in @($Base, "$Base\queue", "$Base\out", "$Base\temp")) { New-AdminFolder $folder $false }

    $stopped = $true
    Stop-Worker
    if (Test-Path -LiteralPath $InstallRoot) { Rename-Tree $InstallRoot $old }
    $moved = $true
    Rename-Tree $stage $InstallRoot
    $action = New-ScheduledTaskAction -Execute $Pythonw -Argument "-I `"$Worker`" worker" -WorkingDirectory $InstallRoot
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $Identity.Name
    $principal = New-ScheduledTaskPrincipal -UserId $Identity.Name -LogonType Interactive -RunLevel Highest
    $settings = New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
    Register-ScheduledTask -TaskName $Name -Action $action -Trigger $trigger -Principal $principal -Settings $settings -Force | Out-Null
    Assert-OthersCannotWrite @($InstallRoot, "$InstallRoot\python\Lib\site-packages\PIL", $DataRoot, $Base, "$Base\queue")
    $ping = Start-Worker
    $stopped = $moved = $false
    # The new one works. The next setup deletes what is left of the old one.
    try { Remove-Tree $old } catch { }
    $ping
} catch {
    $failure = $_
    if ($moved) {
        Stop-Worker
        Remove-Tree $InstallRoot
        if (Test-Path -LiteralPath $old) { Rename-Tree $old $InstallRoot }
    }
    if ($stopped) {
        if (Test-Path -LiteralPath $InstallRoot) {
            Start-ScheduledTask -TaskName $Name
        } else {
            Unregister-ScheduledTask -TaskName $Name -Confirm:$false -ErrorAction SilentlyContinue
        }
    }
    throw $failure
} finally {
    Remove-Tree $stage
    $lock.Dispose()
    if (-not (Test-Path -LiteralPath $InstallRoot)) { Remove-Tree $DataRoot }
}
