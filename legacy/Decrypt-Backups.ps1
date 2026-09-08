<#
.SYNOPSIS
    Convert MakeMKV *encrypted* Blu-ray / UHD full-disc backups (.tar) into
    decrypted, spec-correct UDF 2.50 Blu-ray ISOs, then delete the originals.

.DESCRIPTION
    For every "<Name>.tar" in -Source (default M:\backup):

      1. list the tar, find its top-level folder and count BDMV\STREAM\*.m2ts
      2. extract it to local scratch (dropping macOS "._*" sidecars)
      3. ImgBurn  -> encrypted staging ISO (UDF 2.50)
      4. Mount-DiskImage the staging ISO; makemkvcon "backup --decrypt disc:N"
         against that virtual drive (the only way MakeMKV will decrypt a backup)
      5. verify the decrypted folder (MAKEMKV\ present, m2ts count, MakeMKV
         can open it as file:)
      6. ImgBurn  -> final "<Name>.iso" (UDF 2.50); mount it, compare every
         file against the folder, prove MakeMKV opens it
      7. robocopy the ISO to -Source, SHA-256 the *copy*, write
         "<Name>.iso.sha256" in `shasum -a 256` format (LF, no BOM)
      8. delete "<Name>.tar" + "<Name>.tar.sha256" (unless -KeepOriginals)

    State lives under "<Source>\.work\": logs\ (per disc), done\ (markers so a
    re-run resumes) and failed\ (reason files). Scratch is wiped per disc.

    Must run in an interactive desktop session (RDP) because ImgBurn is a GUI
    program. Windows PowerShell 5.1 compatible.

.PARAMETER Only
    One or more wildcard patterns matched against the tar file name,
    e.g. -Only 'Batman Begins*Special*' or -Only '*[[]UHD[]]*'.
    (Square brackets are wildcard metacharacters; escape them as shown.)

.EXAMPLE
    .\Decrypt-Backups.ps1 -DryRun
    .\Decrypt-Backups.ps1 -KeepOriginals -Only 'Batman Begins (2005) Special Features*'
    .\Decrypt-Backups.ps1
#>
[CmdletBinding()]
param(
    [string]   $Source     = 'M:\backup',
    [string]   $Scratch    = 'D:\work',
    [string[]] $Only       = @(),
    [switch]   $KeepOriginals,
    [switch]   $DryRun,
    [string]   $MakeMkvCon = 'C:\Program Files (x86)\MakeMKV\makemkvcon64.exe',
    [string]   $ImgBurn    = 'C:\Program Files (x86)\ImgBurn\ImgBurn.exe',
    [string]   $Tar        = (Join-Path $env:SystemRoot 'System32\tar.exe'),
    [int]      $ImgBurnTimeoutMin = 120,
    [int]      $MakeMkvTimeoutMin = 240,
    [int]      $InfoTimeoutMin    = 45,
    [int]      $TarTimeoutMin     = 120
)

Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'
$ProgressPreference    = 'SilentlyContinue'

# ----------------------------------------------------------------------------
# Logging
# ----------------------------------------------------------------------------
$script:MasterLog = $null
$script:DiscLog   = $null

function Write-Log {
    param([string]$Message, [string]$Level = 'INFO')
    $line = '{0} [{1}] {2}' -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'), $Level, $Message
    switch ($Level) {
        'WARN'  { Write-Host $line -ForegroundColor Yellow }
        'ERROR' { Write-Host $line -ForegroundColor Red }
        'OK'    { Write-Host $line -ForegroundColor Green }
        default { Write-Host $line }
    }
    foreach ($f in @($script:MasterLog, $script:DiscLog)) {
        if ($f) { Add-Content -LiteralPath $f -Value $line -Encoding UTF8 }
    }
}

# ----------------------------------------------------------------------------
# Process helper with timeout and optional stdout/stderr capture
# ----------------------------------------------------------------------------
function Invoke-External {
    param(
        [Parameter(Mandatory)] [string] $FilePath,
        [Parameter(Mandatory)] [string] $Arguments,   # raw Windows command line
        [Parameter(Mandatory)] [int]    $TimeoutMin,
        [switch] $Capture
    )
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName        = $FilePath
    $psi.Arguments       = $Arguments
    $psi.UseShellExecute = $false
    if ($Capture) {
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError  = $true
    }
    $p = [System.Diagnostics.Process]::Start($psi)
    $outTask = $null; $errTask = $null
    if ($Capture) {
        $outTask = $p.StandardOutput.ReadToEndAsync()
        $errTask = $p.StandardError.ReadToEndAsync()
    }
    if (-not $p.WaitForExit($TimeoutMin * 60 * 1000)) {
        try { $p.Kill() } catch { }
        throw ('Timed out after {0} min: "{1}" {2}' -f $TimeoutMin, $FilePath, $Arguments)
    }
    $p.WaitForExit()
    $result = [pscustomobject]@{ ExitCode = $p.ExitCode; StdOut = ''; StdErr = '' }
    if ($Capture) {
        $result.StdOut = $outTask.Result
        $result.StdErr = $errTask.Result
    }
    return $result
}

# ----------------------------------------------------------------------------
# tar helpers (Windows' built-in bsdtar)
# ----------------------------------------------------------------------------
function Get-TarInfo {
    param([string]$TarPath)
    $r = Invoke-External -FilePath $Tar -Arguments ('-tf "{0}"' -f $TarPath) -TimeoutMin $TarTimeoutMin -Capture
    if ($r.ExitCode -ne 0) { throw ('tar -tf failed (exit {0}): {1}' -f $r.ExitCode, $r.StdErr.Trim()) }
    $entries = @($r.StdOut -split "`r?`n" |
        ForEach-Object { $_.Trim() } |
        Where-Object { $_ -and ($_ -notmatch '(^|/)\._') -and ($_ -notmatch '(^|/)\.DS_Store$') })
    if ($entries.Count -eq 0) { throw 'tar listing is empty' }
    $tops = @($entries | ForEach-Object { ($_ -split '/')[0] } | Sort-Object -Unique)
    if ($tops.Count -ne 1) { throw ('expected exactly one top-level folder in tar, found: {0}' -f ($tops -join ', ')) }
    $m2ts = @($entries | Where-Object { $_ -match '^[^/]+/BDMV/STREAM/[^/]+\.m2ts$' }).Count
    if ($m2ts -eq 0) { throw 'no BDMV/STREAM/*.m2ts in tar; not a Blu-ray backup?' }
    if (-not ($entries | Where-Object { $_ -match '^[^/]+/discatt\.dat$' })) {
        Write-Log 'discatt.dat not found in tar; MakeMKV may not be able to decrypt this one' 'WARN'
    }
    return [pscustomobject]@{ Top = $tops[0]; M2tsCount = $m2ts }
}

function Expand-Tar {
    param([string]$TarPath, [string]$DestDir)
    New-Item -ItemType Directory -Force -Path $DestDir | Out-Null
    $args = '-xf "{0}" -C "{1}" --exclude "._*" --exclude ".DS_Store"' -f $TarPath, $DestDir
    $r = Invoke-External -FilePath $Tar -Arguments $args -TimeoutMin $TarTimeoutMin -Capture
    if ($r.ExitCode -ne 0) { throw ('tar -xf failed (exit {0}): {1}' -f $r.ExitCode, $r.StdErr.Trim()) }
}

# ----------------------------------------------------------------------------
# ImgBurn: build a UDF 2.50 image from a folder (folder contents become root)
# ----------------------------------------------------------------------------
function New-ImgBurnIso {
    param([string]$SrcDir, [string]$DestIso, [string]$Label, [string]$LogPath)
    foreach ($f in @($DestIso, $LogPath)) {
        if (Test-Path -LiteralPath $f) { Remove-Item -LiteralPath $f -Force }
    }
    $args = ('/MODE BUILD /BUILDINPUTMODE STANDARD /BUILDOUTPUTMODE IMAGEFILE ' +
             '/SRC "{0}" /DEST "{1}" ' +
             '/FILESYSTEM "UDF" /UDFREVISION "2.50" /VOLUMELABEL "{2}" ' +
             '/PRESERVEFULLPATHNAMES NO /ROOTFOLDER YES /RECURSESUBDIRECTORIES YES ' +
             '/INCLUDEHIDDENFILES YES /INCLUDESYSTEMFILES YES /OVERWRITE YES ' +
             '/NOIMAGEDETAILS /LOG "{3}" /START /CLOSE') -f $SrcDir, $DestIso, $Label, $LogPath
    Write-Log ('ImgBurn: {0} -> {1} (label {2})' -f $SrcDir, $DestIso, $Label)
    $r = Invoke-External -FilePath $ImgBurn -Arguments $args -TimeoutMin $ImgBurnTimeoutMin
    $logText = ''
    if (Test-Path -LiteralPath $LogPath) { $logText = Get-Content -LiteralPath $LogPath -Raw }
    if ($logText -notmatch 'Operation Successfully Completed') {
        throw ('ImgBurn did not report success (exit {0}); see {1}' -f $r.ExitCode, $LogPath)
    }
    if (-not (Test-Path -LiteralPath $DestIso)) { throw ('ImgBurn produced no file at {0}' -f $DestIso) }
    $srcBytes = (Get-ChildItem -LiteralPath $SrcDir -Recurse -File -Force | Measure-Object Length -Sum).Sum
    $isoBytes = (Get-Item -LiteralPath $DestIso).Length
    if ($isoBytes -lt $srcBytes) { throw ('ISO is smaller ({0} B) than its source folder ({1} B)' -f $isoBytes, $srcBytes) }
    Write-Log ('ImgBurn OK: {0:N0} bytes' -f $isoBytes)
}

# ----------------------------------------------------------------------------
# ISO mount helpers
# ----------------------------------------------------------------------------
function Mount-IsoGetLetter {
    param([string]$Path)
    $img = Mount-DiskImage -ImagePath $Path -StorageType ISO -PassThru
    for ($i = 0; $i -lt 30; $i++) {
        $vol = $img | Get-Volume -ErrorAction SilentlyContinue
        if ($vol -and $vol.DriveLetter) { return ([string]$vol.DriveLetter).ToUpperInvariant() }
        Start-Sleep -Seconds 2
        $img = Get-DiskImage -ImagePath $Path
    }
    throw ('mounted {0} but no drive letter appeared' -f $Path)
}

function Dismount-IsoQuiet {
    param([string]$Path)
    if (-not $Path) { return }
    try {
        if (Test-Path -LiteralPath $Path) {
            Dismount-DiskImage -ImagePath $Path -ErrorAction SilentlyContinue | Out-Null
        }
    } catch { }
}

# ----------------------------------------------------------------------------
# MakeMKV helpers
# ----------------------------------------------------------------------------
function Get-MakeMkvDrives {
    # "info disc:9999" lists drives as DRV: lines, then fails to open disc 9999 (expected).
    $r = Invoke-External -FilePath $MakeMkvCon -Arguments '-r info disc:9999' -TimeoutMin 5 -Capture
    $drives = @()
    foreach ($line in ($r.StdOut -split "`r?`n")) {
        if ($line -match '^DRV:(\d+),(\d+),(\d+),(\d+),"(.*?)","(.*?)","(.*?)"\s*$') {
            $drives += [pscustomobject]@{
                Index  = [int]$Matches[1]
                State  = [int]$Matches[2]   # 256 = no drive in this slot
                Name   = $Matches[5]
                Label  = $Matches[6]
                Device = $Matches[7]
            }
        }
    }
    return $drives
}

function Wait-MakeMkvDiscIndex {
    param([string]$Letter, [int]$TimeoutSec = 180)
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    do {
        $d = Get-MakeMkvDrives | Where-Object { $_.State -ne 256 -and $_.Device -like ($Letter + '*') } | Select-Object -First 1
        if ($d) {
            Write-Log ('MakeMKV sees {0} as disc:{1} ("{2}", label "{3}")' -f $d.Device, $d.Index, $d.Name, $d.Label)
            return $d.Index
        }
        Start-Sleep -Seconds 5
    } while ((Get-Date) -lt $deadline)
    throw ('MakeMKV never listed drive {0}:' -f $Letter)
}

function Invoke-MakeMkvDecrypt {
    param([int]$Index, [string]$DestDir, [string]$LogPath)
    New-Item -ItemType Directory -Force -Path $DestDir | Out-Null
    if (Test-Path -LiteralPath $LogPath) { Remove-Item -LiteralPath $LogPath -Force }
    $args = ('-r --decrypt --cache=1024 --noscan --messages="{0}" --progress=-same backup --decrypt disc:{1} "{2}"' -f $LogPath, $Index, $DestDir)
    Write-Log ('makemkvcon backup --decrypt disc:{0} -> {1}' -f $Index, $DestDir)
    $r = Invoke-External -FilePath $MakeMkvCon -Arguments $args -TimeoutMin $MakeMkvTimeoutMin -Capture
    $text = ''
    if (Test-Path -LiteralPath $LogPath) { $text = Get-Content -LiteralPath $LogPath -Raw }
    if ($r.StdOut) { Add-Content -LiteralPath ($LogPath + '.stdout.txt') -Value $r.StdOut -Encoding UTF8 }
    if ($r.ExitCode -ne 0) { throw ('makemkvcon exited {0}; see {1}' -f $r.ExitCode, $LogPath) }
    if ($text -match 'Backup failed|Failed to') { throw ('makemkvcon reported a failure; see {0}' -f $LogPath) }
    if ($text -notmatch 'Backup done') { Write-Log 'makemkvcon exit 0 but no "Backup done" message; relying on folder verification' 'WARN' }
}

function Test-MakeMkvOpens {
    param([string]$SourceSpec, [string]$LogPath)
    $args = ('-r --noscan --minlength=0 info "{0}"' -f $SourceSpec)
    $r = Invoke-External -FilePath $MakeMkvCon -Arguments $args -TimeoutMin $InfoTimeoutMin -Capture
    Set-Content -LiteralPath $LogPath -Value $r.StdOut -Encoding UTF8
    if ($r.ExitCode -ne 0) { throw ('makemkvcon info "{0}" exited {1}; see {2}' -f $SourceSpec, $r.ExitCode, $LogPath) }
    $titles = @(@([regex]::Matches($r.StdOut, '(?m)^TINFO:(\d+),')) | ForEach-Object { $_.Groups[1].Value } | Sort-Object -Unique)
    Write-Log ('MakeMKV opened {0}: {1} title(s)' -f $SourceSpec, $titles.Count)
}

# ----------------------------------------------------------------------------
# Verification helpers
# ----------------------------------------------------------------------------
function Test-DecryptedFolder {
    param([string]$Dir, [int]$ExpectedM2ts)
    if (-not (Test-Path -LiteralPath (Join-Path $Dir 'BDMV'))) { throw 'decrypted folder has no BDMV' }
    if (-not (Test-Path -LiteralPath (Join-Path $Dir 'MAKEMKV'))) { throw 'no MAKEMKV folder: MakeMKV did not write a decrypted backup' }
    if (Test-Path -LiteralPath (Join-Path $Dir 'discatt.dat')) { Write-Log 'discatt.dat still present in output (unexpected for a decrypted backup)' 'WARN' }
    $stream = Join-Path $Dir 'BDMV\STREAM'
    $n = @(Get-ChildItem -LiteralPath $stream -Filter *.m2ts -File).Count
    if ($n -ne $ExpectedM2ts) { throw ('decrypted STREAM has {0} m2ts, source had {1}' -f $n, $ExpectedM2ts) }
    Write-Log ('decrypted folder OK: {0} m2ts, MAKEMKV\ present' -f $n)
}

function Compare-FolderToMount {
    param([string]$Folder, [string]$Letter)
    $root = $Letter + ':\'
    $a = @{}
    Get-ChildItem -LiteralPath $Folder -Recurse -File -Force | ForEach-Object {
        $a[$_.FullName.Substring($Folder.Length).TrimStart('\').ToLowerInvariant()] = $_.Length
    }
    $b = @{}
    Get-ChildItem -LiteralPath $root -Recurse -File -Force | ForEach-Object {
        $b[$_.FullName.Substring($root.Length).TrimStart('\').ToLowerInvariant()] = $_.Length
    }
    $problems = @()
    foreach ($k in $a.Keys) {
        if (-not $b.ContainsKey($k))  { $problems += ('missing in ISO: ' + $k); continue }
        if ($a[$k] -ne $b[$k])        { $problems += ('size differs: ' + $k) }
    }
    foreach ($k in $b.Keys) { if (-not $a.ContainsKey($k)) { $problems += ('extra in ISO: ' + $k) } }
    if ($problems.Count) { throw ('ISO content mismatch: ' + (($problems | Select-Object -First 10) -join '; ')) }
    Write-Log ('ISO content matches folder: {0} files' -f $a.Count)
}

function Get-VolumeLabel {
    param([string]$Top, [string]$Name)
    if ($Top -match '^[A-Z0-9_]{1,30}$') { return $Top }   # original disc label, e.g. INCEPTION
    $s = ($Name.ToUpperInvariant() -replace '[^A-Z0-9]+', '_').Trim('_')
    if ($s.Length -gt 30) { $s = $s.Substring(0, 30).TrimEnd('_') }
    return $s
}

function Clear-Scratch {
    foreach ($sub in @('src', 'iso', 'dec', 'out')) {
        $d = Join-Path $Scratch $sub
        if (Test-Path -LiteralPath $d) {
            Get-ChildItem -LiteralPath $d -Force | ForEach-Object { Remove-Item -LiteralPath $_.FullName -Recurse -Force }
        } else {
            New-Item -ItemType Directory -Force -Path $d | Out-Null
        }
    }
}

function Write-Sha256File {
    param([string]$FilePath, [string]$Sha256Path)
    $hash = (Get-FileHash -LiteralPath $FilePath -Algorithm SHA256).Hash.ToLowerInvariant()
    $line = '{0}  {1}' -f $hash, (Split-Path -Leaf $FilePath)
    [System.IO.File]::WriteAllText($Sha256Path, $line + "`n", (New-Object System.Text.UTF8Encoding($false)))
    return $hash
}

# ----------------------------------------------------------------------------
# Per-disc pipeline
# ----------------------------------------------------------------------------
function Convert-OneBackup {
    param([System.IO.FileInfo]$TarFile, [string]$LogDir)

    $name     = $TarFile.BaseName                       # "Dune (2021) [UHD]"
    $isoName  = $name + '.iso'
    $srcDir   = Join-Path $Scratch 'src'
    $encIso   = Join-Path $Scratch 'iso\enc.iso'
    $decRoot  = Join-Path $Scratch 'dec'
    $outIso   = Join-Path (Join-Path $Scratch 'out') $isoName
    $finalIso = Join-Path $Source $isoName
    $shaFile  = $finalIso + '.sha256'
    $mounted  = $null

    if (Test-Path -LiteralPath $finalIso) { throw ('{0} already exists in {1}; refusing to overwrite' -f $isoName, $Source) }

    try {
        Clear-Scratch

        # 1. inspect
        Write-Log ('tar listing {0} ({1:N1} GB)' -f $TarFile.Name, ($TarFile.Length / 1e9))
        $info  = Get-TarInfo -TarPath $TarFile.FullName
        $top   = $info.Top
        $label = Get-VolumeLabel -Top $top -Name $name
        Write-Log ('top folder "{0}", {1} m2ts, volume label {2}' -f $top, $info.M2tsCount, $label)

        # 2. extract
        Write-Log 'extracting'
        Expand-Tar -TarPath $TarFile.FullName -DestDir $srcDir
        $extracted = Join-Path $srcDir $top
        if (-not (Test-Path -LiteralPath (Join-Path $extracted 'BDMV'))) { throw ('no BDMV under {0} after extraction' -f $extracted) }

        # 3. encrypted staging ISO
        New-ImgBurnIso -SrcDir $extracted -DestIso $encIso -Label $label -LogPath (Join-Path $LogDir ($name + '.imgburn-staging.log'))
        Remove-Item -LiteralPath $extracted -Recurse -Force

        # 4. mount + decrypt
        $letter  = Mount-IsoGetLetter -Path $encIso
        $mounted = $encIso
        Write-Log ('staging ISO mounted as {0}:' -f $letter)
        $idx = Wait-MakeMkvDiscIndex -Letter $letter
        $decDir = Join-Path $decRoot $top
        Invoke-MakeMkvDecrypt -Index $idx -DestDir $decDir -LogPath (Join-Path $LogDir ($name + '.makemkv-backup.log'))
        Dismount-IsoQuiet -Path $encIso
        $mounted = $null
        Remove-Item -LiteralPath $encIso -Force

        # 5. verify decrypted folder
        Test-DecryptedFolder -Dir $decDir -ExpectedM2ts $info.M2tsCount
        Test-MakeMkvOpens -SourceSpec ('file:' + $decDir) -LogPath (Join-Path $LogDir ($name + '.makemkv-info-folder.log'))

        # 6. final ISO + verification
        New-ImgBurnIso -SrcDir $decDir -DestIso $outIso -Label $label -LogPath (Join-Path $LogDir ($name + '.imgburn-final.log'))
        $letter  = Mount-IsoGetLetter -Path $outIso
        $mounted = $outIso
        Compare-FolderToMount -Folder $decDir -Letter $letter
        $idx = Wait-MakeMkvDiscIndex -Letter $letter
        Test-MakeMkvOpens -SourceSpec ('disc:' + $idx) -LogPath (Join-Path $LogDir ($name + '.makemkv-info-iso.log'))
        Dismount-IsoQuiet -Path $outIso
        $mounted = $null
        Remove-Item -LiteralPath $decDir -Recurse -Force

        # 7. copy to NAS, hash the copy
        Write-Log ('copying {0} to {1}' -f $isoName, $Source)
        & robocopy.exe (Join-Path $Scratch 'out') $Source $isoName /J /NP /NJH /NJS /NDL /R:3 /W:15 | Out-Null
        $rc = $LASTEXITCODE
        if ($rc -ge 8) { throw ('robocopy failed with exit code {0}' -f $rc) }
        $outLen = (Get-Item -LiteralPath $outIso).Length
        $dstLen = (Get-Item -LiteralPath $finalIso).Length
        if ($outLen -ne $dstLen) { throw ('copied size {0} != local size {1}' -f $dstLen, $outLen) }
        Write-Log 'hashing the copy on the NAS'
        $hash = Write-Sha256File -FilePath $finalIso -Sha256Path $shaFile
        Write-Log ('sha256 {0}' -f $hash)
        Remove-Item -LiteralPath $outIso -Force

        # 8. retire originals
        if ($KeepOriginals) {
            Write-Log 'KeepOriginals set: leaving the encrypted tar in place'
        } else {
            Remove-Item -LiteralPath $TarFile.FullName -Force
            $tarSha = $TarFile.FullName + '.sha256'
            if (Test-Path -LiteralPath $tarSha) { Remove-Item -LiteralPath $tarSha -Force }
            Write-Log 'deleted encrypted tar + .sha256'
        }
    }
    finally {
        if ($mounted) { Dismount-IsoQuiet -Path $mounted }
        # leave scratch contents for inspection on failure; Clear-Scratch runs before the next disc
    }
}

# ----------------------------------------------------------------------------
# Main
# ----------------------------------------------------------------------------
if (-not (Test-Path -LiteralPath $Source)) { throw ('source path not found: {0}' -f $Source) }
$scratchRoot = [System.IO.Path]::GetPathRoot($Scratch)
if (-not (Test-Path -LiteralPath $scratchRoot)) { throw ('scratch drive not found: {0}' -f $scratchRoot) }
New-Item -ItemType Directory -Force -Path $Scratch | Out-Null
foreach ($t in @($MakeMkvCon, $ImgBurn, $Tar)) { if (-not (Test-Path -LiteralPath $t)) { throw ('tool not found: {0}' -f $t) } }

$workDir = Join-Path $Source '.work'
$logDir  = Join-Path $workDir 'logs'
$doneDir = Join-Path $workDir 'done'
$failDir = Join-Path $workDir 'failed'
foreach ($d in @($workDir, $logDir, $doneDir, $failDir)) { New-Item -ItemType Directory -Force -Path $d | Out-Null }
$script:MasterLog = Join-Path $logDir '_master.log'

$all = @(Get-ChildItem -LiteralPath $Source -Filter *.tar -File)
$sel = $all
if ($Only.Count -gt 0) {
    $sel = @($sel | Where-Object { $n = $_.Name; @($Only | Where-Object { $n -like $_ }).Count -gt 0 })
}
$sel = @($sel | Where-Object { -not (Test-Path -LiteralPath (Join-Path $doneDir $_.BaseName)) })
$sel = @($sel | Sort-Object @{ Expression = { if ($_.Name -match '\[UHD\]') { 1 } else { 0 } } }, Length)

$totalGB = ($sel | Measure-Object Length -Sum).Sum / 1e9
Write-Log ('{0} tar(s) in {1}; {2} selected ({3:N0} GB). KeepOriginals={4}' -f $all.Count, $Source, $sel.Count, $totalGB, [bool]$KeepOriginals)

if ($DryRun -or $sel.Count -eq 0) {
    $sel | ForEach-Object { '{0,8:N1} GB  {1}' -f ($_.Length / 1e9), $_.Name } | Write-Host
    Write-Log 'dry run / nothing to do'
    return
}

$largest = ($sel | Measure-Object Length -Maximum).Maximum
$free = (Get-PSDrive -Name ($Scratch.Substring(0, 1))).Free
if ($free -lt 2.2 * $largest) {
    Write-Log ('scratch free space {0:N0} GB is below 2.2x the largest selected tar ({1:N0} GB); large discs may fail' -f ($free / 1e9), ($largest / 1e9)) 'WARN'
}

$ok = 0; $bad = 0
$batchStart = Get-Date
foreach ($tarFile in $sel) {
    $name = $tarFile.BaseName
    $script:DiscLog = Join-Path $logDir ($name + '.log')
    $t0 = Get-Date
    Write-Log ('===== START {0} =====' -f $name)
    try {
        Convert-OneBackup -TarFile $tarFile -LogDir $logDir
        New-Item -ItemType File -Force -Path (Join-Path $doneDir $name) | Out-Null
        $failMarker = Join-Path $failDir $name
        if (Test-Path -LiteralPath $failMarker) { Remove-Item -LiteralPath $failMarker -Force }
        $ok++
        Write-Log ('===== DONE  {0} in {1:N0} min =====' -f $name, ((Get-Date) - $t0).TotalMinutes) 'OK'
    }
    catch {
        $bad++
        $msg = $_.Exception.Message
        Write-Log ('===== FAILED {0}: {1} =====' -f $name, $msg) 'ERROR'
        Set-Content -LiteralPath (Join-Path $failDir $name) -Value $msg -Encoding UTF8
        # remove any half-written final artifacts so a re-run starts clean
        foreach ($f in @((Join-Path $Source ($name + '.iso')), (Join-Path $Source ($name + '.iso.sha256')))) {
            if (Test-Path -LiteralPath $f) { Remove-Item -LiteralPath $f -Force }
        }
    }
    finally {
        $script:DiscLog = $null
    }
}

Write-Log ('BATCH FINISHED: {0} ok, {1} failed, {2:N1} h elapsed. Failures (if any) are listed in {3}' -f $ok, $bad, ((Get-Date) - $batchStart).TotalHours, $failDir) $(if ($bad) { 'WARN' } else { 'OK' })
