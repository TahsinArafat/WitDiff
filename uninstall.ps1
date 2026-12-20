# Remove a WitDiff install, without needing the binary.
#
#   .\uninstall.ps1                    # what would be removed
#   .\uninstall.ps1 -Execute          # remove it
#   .\uninstall.ps1 -KeepIntegrations
#
# Why this exists: `witdiff uninstall` needs the binary, and the documented
# install path is `curl ... | sh`, which leaves no copy of the installer either.
# So a user whose binary is broken, or whose alpha predates the `uninstall`
# subcommand, has no documented way back to a clean state. This script is the
# fallback, and it needs nothing but PowerShell.
#
# Like install.sh, the paths here are restricted to the locations the installer
# writes. Anything else is reported rather than deleted.
[CmdletBinding()]
param(
  [switch]$Execute,
  [switch]$KeepIntegrations,
  [switch]$System
)

$ErrorActionPreference = 'Stop'

function Show-Usage {
  Write-Host @'
Remove a WitDiff install.

  .\uninstall.ps1                    # report what would be removed
  .\uninstall.ps1 -Execute          # remove it
  .\uninstall.ps1 -KeepIntegrations # skip home integrations
  .\uninstall.ps1 -System           # also check Program Files

With no -Execute nothing is deleted, so the dry run is the default: a
destructive script that acts the moment you run it is one you cannot inspect
first. Both witdiff uninstall and install.sh --uninstall exist and remove more
than this does; reach for those when they work.
'@
}

foreach ($arg in $args) {
  if ($arg -in @('-h', '--help', '-?', '/?')) { Show-Usage; exit 0 }
}

$removed = 0
$refused = 0

# Never follow a symlink out of the directories this script owns, and never
# remove anything the installer would not have written. The allowed list below
# is the same one install.sh enforces.
function Remove-KnownBinary {
  param([string]$Path)

  $home_ = if ($env:HOME) { $env:HOME } else { $env:USERPROFILE }
  $allowed = @(
    (Join-Path $home_ '.local\bin\witdiff.exe'),
    (Join-Path $home_ '.local\bin\witdiff'),
    (Join-Path $env:LOCALAPPDATA 'Programs\witdiff\witdiff.exe'),
    $(if ($env:ProgramFiles) { Join-Path $env:ProgramFiles 'witdiff\witdiff.exe' })
  )

  if ($allowed -notcontains $Path) {
    Write-Host "  REFUSED           : $Path (outside the known install locations)"
    $script:refused = $script:refused + 1
    return
  }
  $item = Get-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
  if (-not $item) { return }
  if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    Write-Host "  REFUSED           : $Path is not a plain file"
    $script:refused = $script:refused + 1
    return
  }

  if ($Execute) {
    Remove-Item -LiteralPath $Path -Force
    Write-Host "  removed            : $Path"
  } else {
    Write-Host "  would remove       : $Path"
  }
  $script:removed = $script:removed + 1
}

# Never follow a linked config or record directory below the selected home.
function Test-PlainParents {
  param([string]$Path, [string]$ScopeRoot)
  $parent = [IO.Path]::GetDirectoryName($Path)
  while ($parent -and ($parent -ne $ScopeRoot)) {
    $item = Get-Item -LiteralPath $parent -Force -ErrorAction SilentlyContinue
    if ($item -and (-not $item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint))) {
      return $false
    }
    $parent = [IO.Path]::GetDirectoryName($parent)
  }
  return ($parent -eq $ScopeRoot)
}

function Remove-OwnedIntegration {
  param([string]$Relative, [string]$Key)
  $path = Join-Path $homeRoot $Relative
  $record = Join-Path $homeRoot ".witdiff/integrations-v1/global/$Key"
  if (-not (Test-PlainParents -Path $path -ScopeRoot $homeRoot)) {
    Write-Host "  kept (linked path) : $path"
    return
  }
  $item = Get-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
  if (-not $item) { return }
  if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    Write-Host "  kept (not a file)  : $path"
    return
  }
  if (-not (Test-PlainParents -Path $record -ScopeRoot $homeRoot)) {
    Write-Host "  kept (unrecorded)  : $path"
    return
  }
  $original = Get-Item -LiteralPath $record -Force -ErrorAction SilentlyContinue
  if (-not $original -or $original.PSIsContainer -or ($original.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    Write-Host "  kept (unrecorded)  : $path"
    return
  }
  if ($item.Length -ne $original.Length -or
      (Get-FileHash -LiteralPath $path).Hash -ne (Get-FileHash -LiteralPath $record).Hash) {
    Write-Host "  kept (modified)    : $path"
    return
  }
  if ($Execute) {
    Remove-Item -LiteralPath $path -Force
    Remove-Item -LiteralPath $record -Force
    Write-Host "  removed            : $path"
    if ($Relative.EndsWith('/skills/witdiff/SKILL.md')) {
      # Unlike Remove-Item -Recurse, this never removes the user's additions.
      try { [IO.Directory]::Delete([IO.Path]::GetDirectoryName($path), $false) }
      catch [IO.IOException] { }
    }
  } else {
    Write-Host "  would remove       : $path"
  }
  $script:removed = $script:removed + 1
}

$home_ = if ($env:HOME) { $env:HOME } else { $env:USERPROFILE }

Write-Host 'WitDiff uninstall'
Write-Host ''

Write-Host 'Binary'
foreach ($p in @(
    (Join-Path $home_ '.local\bin\witdiff.exe'),
    (Join-Path $home_ '.local\bin\witdiff'),
    (Join-Path $env:LOCALAPPDATA 'Programs\witdiff\witdiff.exe')
  )) { Remove-KnownBinary -Path $p }
if ($System -and $env:ProgramFiles) {
  Remove-KnownBinary -Path (Join-Path $env:ProgramFiles 'witdiff\witdiff.exe')
}

if (-not $KeepIntegrations) {
  Write-Host ''
  Write-Host 'Agent integrations (home)'
  $homeRoot = (Get-Item -LiteralPath $home_ -ErrorAction Stop).FullName
  Remove-OwnedIntegration '.claude/skills/witdiff/SKILL.md' 'claude-skill'
  Remove-OwnedIntegration '.config/opencode/plugins/witdiff.ts' 'opencode-plugin'
  Remove-OwnedIntegration '.config/opencode/skills/witdiff/SKILL.md' 'opencode-skill'

  Write-Host ''
  Write-Host 'Pi keeps its own record. Inspect it with:'
  Write-Host '  grep -A2 packages .pi/settings.json    # or ~/.pi/agent/settings.json'
  Write-Host 'and remove the entry with `pi remove <source>`.'
}

Write-Host ''
if ($refused -gt 0) {
  Write-Host 'Some paths were outside the known install locations; remove them yourself.'
  exit 1
}
if (-not $Execute) {
  Write-Host 'Dry run: nothing was removed. Re-run with -Execute to remove it.'
  exit 0
}
Write-Host "Done: $removed removed."
if ($removed -eq 0) {
  Write-Host 'No binary or unchanged recorded integrations were removed.'
}
