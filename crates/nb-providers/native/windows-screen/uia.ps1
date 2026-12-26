# Lists the buttons, fields and texts of a window, or of the one in front.
param([string]$Window, [int]$Max = 250)
$env:PSModulePath = "$PSHOME\Modules"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -TypeDefinition 'using System;using System.Runtime.InteropServices;public static class DpiX{[DllImport("user32.dll")]public static extern bool SetProcessDpiAwarenessContext(IntPtr value);[DllImport("user32.dll")]public static extern IntPtr GetForegroundWindow();}'
[void][DpiX]::SetProcessDpiAwarenessContext([IntPtr](-4))
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, UIAutomationClientsideProviders
# What Windows knows about classic programs. Without it their fields and buttons have no role, and empty fields are missing.
$Classic = [UIAutomationClientsideProviders.UIAutomationClientSideProviders]::ClientSideProviderDescriptionTable
# The first use fails in PowerShell, because Windows looks for the program's main file there.
try { [System.Windows.Automation.ClientSettings]::RegisterClientSideProviders($Classic) }
catch { [System.Windows.Automation.ClientSettings]::RegisterClientSideProviders($Classic) }
$Automation = [System.Windows.Automation.AutomationElement]
if ($Window) { $Handle = [IntPtr][int64]$Window } else { $Handle = [DpiX]::GetForegroundWindow() }
$Cache = New-Object System.Windows.Automation.CacheRequest
$Cache.TreeScope = [System.Windows.Automation.TreeScope]::Element
foreach ($Property in @($Automation::NameProperty, $Automation::ControlTypeProperty, $Automation::BoundingRectangleProperty, $Automation::AutomationIdProperty, $Automation::IsEnabledProperty)) { $Cache.Add($Property) }
$Condition = New-Object System.Windows.Automation.AndCondition(
    (New-Object System.Windows.Automation.PropertyCondition($Automation::IsOffscreenProperty, $false)),
    (New-Object System.Windows.Automation.PropertyCondition($Automation::IsControlElementProperty, $true)))
$Active = $Cache.Activate()
try {
    $Root = $Automation::FromHandle($Handle)
    $Elements = $Root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $Condition)
} finally { $Active.Dispose() }
$OutputElements = New-Object System.Collections.Generic.List[object]
foreach ($Element in $Elements) {
    if ($OutputElements.Count -ge $Max) { break }
    try {
        $Cached = $Element.Cached
        $Rect = $Cached.BoundingRectangle
        if ($Rect.IsEmpty -or $Rect.Width -le 0) { continue }
        $Name = $Cached.Name
        $Type = $Cached.ControlType.ProgrammaticName -replace '^ControlType\.', ''
        if (-not $Name -and $Type -in @('Group','Pane','Custom','Text','Image')) { continue }
        $Value = $null
        $Text = $null
        $Pattern = $null
        if ($Type -in @('Edit', 'Document')) {
            if ($Element.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$Pattern)) {
                $Value = $Pattern.Current.Value
                if ($Value.Length -gt 32768) { $Value = $Value.Substring(0, 32768) }
            }
            $Pattern = $null
            if ($Element.TryGetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern, [ref]$Pattern)) {
                $Text = $Pattern.DocumentRange.GetText(32768)
            }
        }
        $OutputElements.Add([pscustomobject]@{
            name = [string]$Name; type = [string]$Type; id = [string]$Cached.AutomationId
            value = $Value; text = $Text
            enabled = [bool]$Cached.IsEnabled
            rect = [int[]]@([int]$Rect.X, [int]$Rect.Y, [int]$Rect.Width, [int]$Rect.Height)
        })
    } catch { }
}
ConvertTo-Json -InputObject ([object[]]$OutputElements.ToArray()) -Depth 4 -Compress
