# Startup script of the temporary Windows machine. Runs as SYSTEM, once, and always ends by
# uploading what there is and deleting the machine.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$Work = 'C:\zirk'
$Metadata = 'http://metadata.google.internal/computeMetadata/v1'
$Storage = 'https://storage.googleapis.com'
$Bash = 'C:\Program Files\Git\usr\bin\bash.exe'
$Outcome = 'setup-failed'

function Get-Meta([string]$Path) {
    for ($i = 0; ; $i++) {
        try { return Invoke-RestMethod -Headers @{ 'Metadata-Flavor' = 'Google' } -Uri "$Metadata/$Path" }
        catch { if ($i -ge 5) { throw }; Start-Sleep -Seconds 3 }
    }
}
function Get-Auth { @{ Authorization = "Bearer $((Get-Meta 'instance/service-accounts/default/token').access_token)" } }
function Get-Verified([string]$Url, [string]$Sha256, [string]$File) {
    & curl.exe -sSfL --retry 5 --retry-all-errors -o $File $Url
    if ($LASTEXITCODE -ne 0) { throw "download failed: $Url" }
    $digest = (Get-FileHash -Algorithm SHA256 -Path $File).Hash
    if ($digest -ne $Sha256) { throw "unexpected SHA-256 for ${File}: $digest" }
}
function Send-File([string]$File, [string]$Name) {
    Invoke-RestMethod -Method Put -Headers (Get-Auth) -InFile $File -Uri "$Storage/$Bucket/$Prefix/$Name" | Out-Null
}

$Bucket = Get-Meta 'instance/attributes/zirk-bucket'
$Run = Get-Meta 'instance/attributes/zirk-run'
$Prefix = "results/$Run/windows"
$Restarted = Test-Path $Work

try {
    if ($Restarted) { $Outcome = 'restarted'; throw 'the machine restarted during the run' }
    New-Item -ItemType Directory -Path "$Work\out", "$Work\src", "$Work\download" | Out-Null
    Start-Transcript -Path "$Work\setup.log" | Out-Null
    $Minutes = [int](Get-Meta 'instance/attributes/zirk-minutes')
    $Deadline = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime.AddMinutes($Minutes - 12)
    $utf8 = New-Object System.Text.UTF8Encoding $false
    [IO.File]::WriteAllText("$Work\suite.sh", (Get-Meta 'instance/attributes/zirk-suite'), $utf8)
    [IO.File]::WriteAllText("$Work\nextest.toml", (Get-Meta 'instance/attributes/zirk-nextest'), $utf8)
    # Scanning every compiled file would slow the whole run; GitHub's runners do the same.
    Set-MpPreference -DisableRealtimeMonitoring $true -ExclusionPath $Work -ErrorAction Continue
    Set-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem' -Name LongPathsEnabled -Value 1

    $sourceUrl = "$Storage/$Bucket/source/$Run/windows/source.tar.gz"
    for ($i = 0; ; $i++) {
        try { Invoke-WebRequest -UseBasicParsing -Headers (Get-Auth) -Uri $sourceUrl -OutFile "$Work\source.tar.gz"; break }
        catch { if ($i -ge 10) { throw }; Start-Sleep -Seconds 6 }
    }
    # The code leaves the bucket as soon as it is here.
    Invoke-RestMethod -Method Delete -Headers (Get-Auth) -Uri $sourceUrl | Out-Null

    # The Visual Studio installer has no stable digest, so its signature is checked instead.
    $vs = "$Work\download\vs_buildtools.exe"
    & curl.exe -sSfL --retry 5 -o $vs https://aka.ms/vs/17/release/vs_buildtools.exe
    $signature = Get-AuthenticodeSignature $vs
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') {
        throw "the Visual Studio installer is not signed by Microsoft: $($signature.Status)"
    }
    # It takes the longest, so the rest is installed meanwhile.
    $vsInstall = Start-Process -PassThru -FilePath $vs -ArgumentList '--quiet --wait --norestart --nocache --add Microsoft.VisualStudio.Component.VC.Tools.x86.x64 --add Microsoft.VisualStudio.Component.Windows11SDK.26100'
    $null = $vsInstall.Handle

    Get-Verified 'https://github.com/git-for-windows/git/releases/download/v2.56.1.windows.2/Git-2.56.1.2-64-bit.exe' '4666c08263a3d9e2b2631cc27a4b4b4fac67ce9815470b8fe10219dc09bd8b1f' "$Work\download\git.exe"
    $git = Start-Process -Wait -PassThru -FilePath "$Work\download\git.exe" -ArgumentList '/VERYSILENT /NORESTART /SUPPRESSMSGBOXES'
    if ($git.ExitCode -ne 0) { throw "the Git installer ended with $($git.ExitCode)" }

    # The same third-party LLVM build as CI; docs/TOOLCHAIN.md explains why.
    Get-Verified 'https://github.com/ip7z/7zip/releases/download/26.06/7zr.exe' 'e80db2dad715a6c5adabe292d31ed54e11f4e9b99ca349827b50573b175891bc' "$Work\download\7zr.exe"
    Get-Verified 'https://github.com/TyrsDev/llvm-package-windows/releases/download/v20.1.8/LLVM-20.1.8-win64.7z' '3c662dd6ce77310b2f7b8c44cb0eb996fe75afd91ac45a86f75f81000821e7d8' "$Work\download\llvm.7z"
    & "$Work\download\7zr.exe" x "$Work\download\llvm.7z" "-o$Work\llvm" -y | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "7zr ended with $LASTEXITCODE" }
    $llvm = Get-ChildItem -Path "$Work\llvm" -Recurse -Filter llvm-config.exe | Select-Object -First 1
    if (-not $llvm) { throw 'the LLVM package has no llvm-config.exe' }
    Move-Item -Path $llvm.Directory.Parent.FullName -Destination 'C:\LLVM'

    & "$env:SystemRoot\System32\tar.exe" -xzf "$Work\source.tar.gz" -C "$Work\src"
    if ($LASTEXITCODE -ne 0) { throw "tar ended with $LASTEXITCODE" }

    $vsInstall.WaitForExit()
    # 3010: installed, a restart is suggested.
    if ($vsInstall.ExitCode -notin 0, 3010) { throw "the Visual Studio installer ended with $($vsInstall.ExitCode)" }
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $vsPath = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (-not $vsPath) { throw 'the C++ tools were not installed' }

    # A local administrator, like GitHub's runners. SYSTEM has another profile and skips
    # permission checks. The password is random and never leaves this machine.
    $bytes = New-Object byte[] 24
    [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
    $password = 'Zk1!' + [Convert]::ToBase64String($bytes)
    New-LocalUser -Name zirk -Password (ConvertTo-SecureString $password -AsPlainText -Force) | Out-Null
    Add-LocalGroupMember -SID 'S-1-5-32-544' -Member zirk
    & icacls.exe $Work /inheritance:r /grant '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' 'zirk:(OI)(CI)F' | Out-Null

    $filter = [string](Get-Meta 'instance/attributes/zirk-filter')
    [IO.File]::WriteAllText("$Work\filter.txt", $filter, $utf8)
    $launcher = @"
@echo off
call "$vsPath\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 90
set "HOME=%USERPROFILE%"
set "ZIRK_WORK=C:/zirk"
set "ZIRK_SYSTEM=windows"
set "ZIRK_BUCKET=$Bucket"
set "ZIRK_PREFIX=$Prefix"
set "LLVM_SYS_201_PREFIX=C:/LLVM"
"$Bash" -c "ZIRK_FILTER=`$(/usr/bin/cat C:/zirk/filter.txt) exec /usr/bin/bash C:/zirk/suite.sh" > C:\zirk\suite.log 2>&1
"@
    [IO.File]::WriteAllText("$Work\run.cmd", ($launcher -replace "`r?`n", "`r`n"), $utf8)

    $action = New-ScheduledTaskAction -Execute "$env:SystemRoot\System32\cmd.exe" -Argument "/d /c $Work\run.cmd" -WorkingDirectory $Work
    $settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -Priority 4
    Register-ScheduledTask -TaskName zirk -Action $action -Settings $settings -User zirk -Password $password -RunLevel Highest | Out-Null
    Start-ScheduledTask -TaskName zirk
    Start-Sleep -Seconds 10
    while ((Get-ScheduledTask -TaskName zirk).State -eq 'Running' -and (Get-Date) -lt $Deadline) { Start-Sleep -Seconds 10 }
    if ((Get-ScheduledTask -TaskName zirk).State -eq 'Running') {
        $Outcome = 'timeout'
        Stop-ScheduledTask -TaskName zirk
    }
    elseif ((Get-ScheduledTaskInfo -TaskName zirk).LastTaskResult -eq 0) { $Outcome = 'complete' }
    else { $Outcome = 'suite-failed' }
}
catch { Write-Host "error: $_`n$($_.ScriptStackTrace)" }
finally {
    Write-Host "finishing: $Outcome"
    try { Stop-Transcript | Out-Null } catch { }
    foreach ($log in 'setup.log', 'suite.log') {
        try { if (Test-Path "$Work\$log") { Send-File "$Work\$log" $log } } catch { Write-Host "upload of ${log}: $_" }
    }
    try {
        if (Test-Path $Bash) {
            $env:ZIRK_WORK = 'C:/zirk'; $env:ZIRK_SYSTEM = 'windows'; $env:ZIRK_BUCKET = $Bucket; $env:ZIRK_PREFIX = $Prefix
            $env:PATH = "C:\Program Files\Git\mingw64\bin;C:\Program Files\Git\usr\bin;$env:PATH"
            & $Bash "$Work\suite.sh".Replace('\', '/') publish
        }
    }
    catch { Write-Host "publish: $_" }
    try {
        [IO.File]::WriteAllText("$env:TEMP\zirk-done", $Outcome)
        Send-File "$env:TEMP\zirk-done" 'done'
    }
    catch { Write-Host "done marker: $_" }
    try {
        $zone = (Get-Meta 'instance/zone').Split('/')[-1]
        $self = "projects/$(Get-Meta 'project/project-id')/zones/$zone/instances/$(Get-Meta 'instance/name')"
        Invoke-RestMethod -Method Delete -Headers (Get-Auth) -Uri "https://compute.googleapis.com/compute/v1/$self" | Out-Null
    }
    catch { Write-Host "self-deletion: $_" }
    # Reached only if the deletion was refused: a machine that is off costs only its disk.
    Start-Sleep -Seconds 90
    Stop-Computer -Force
}
