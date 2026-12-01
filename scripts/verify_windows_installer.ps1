$ErrorActionPreference = 'Stop'
$metadataPath = Join-Path $PSScriptRoot '../artifacts/native-windows/latest.json'
$metadata = Get-Content $metadataPath -Raw | ConvertFrom-Json
$output = $metadata.output
$sourceRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$smokeScript = Join-Path $PSScriptRoot 'windows_installed_smoke.mjs'
$node = (Get-Command node).Source
$sevenZip = (Get-Command 7z).Source
$registry = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$($metadata.productName)"
if ((Test-Path $registry) -or (Test-Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Dioptas Desktop')) { throw 'An existing Dioptas installation must not be replaced by this test' }
$temporary = Join-Path $env:RUNNER_TEMP ('Dioptas Installer Test ' + [guid]::NewGuid().ToString('N'))
$installation = Join-Path $temporary 'Installed App ü'
New-Item -ItemType Directory -Path $temporary | Out-Null
$originalDirectory = Get-Location
$originalProcessDirectory = [Environment]::CurrentDirectory
$receipts = @()
$installed = $false
$expectedThumbprint = $metadata.signerThumbprint
$observedSigner = $null
function Assert-BinarySignature([string]$Path, [string]$Label) {
    $signature = Get-AuthenticodeSignature $Path
    if ($metadata.signing -eq 'unsigned-test') {
        if ($signature.Status -ne 'NotSigned') { throw "Unexpected unsigned-test signature ($Label): $($signature.Status)" }
        return @{ status = $signature.Status.ToString(); subject = $null; thumbprint = $null; timestamped = $false }
    }
    if ($metadata.signing -eq 'authenticode') {
        if ($signature.Status -ne 'Valid' -or !$signature.SignerCertificate -or !$signature.TimeStamperCertificate) {
            throw "Authenticode signing verification failed ($Label): $($signature.Status) ($($signature.StatusMessage))"
        }
    } elseif ($metadata.signing -eq 'signpath-test') {
        if ($signature.Status -notin @('Valid', 'UnknownError') -or !$signature.SignerCertificate) {
            throw "SignPath test-signing verification failed ($Label): $($signature.Status) ($($signature.StatusMessage))"
        }
    } else {
        throw "Unsupported signing mode: $($metadata.signing)"
    }
    $thumbprint = $signature.SignerCertificate.Thumbprint
    if ($script:expectedThumbprint -and $thumbprint -ne $script:expectedThumbprint) {
        throw "Unexpected signer thumbprint ($Label): $thumbprint (expected $($script:expectedThumbprint))"
    }
    if (!$script:expectedThumbprint) { $script:expectedThumbprint = $thumbprint }
    if (!$script:observedSigner) {
        $script:observedSigner = @{
            subject = $signature.SignerCertificate.Subject
            thumbprint = $thumbprint
            timestamped = [bool]$signature.TimeStamperCertificate
        }
    }
    return @{
        status = $signature.Status.ToString()
        subject = $signature.SignerCertificate.Subject
        thumbprint = $thumbprint
        timestamped = [bool]$signature.TimeStamperCertificate
    }
}
try {
    Set-Location $temporary
    [Environment]::CurrentDirectory = $temporary
    $installers = @()
    foreach ($build in $metadata.builds) {
        $file = Join-Path $temporary (Split-Path $build.installer -Leaf)
        Copy-Item $build.installer $file
        $hash = (Get-FileHash $file -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($hash -ne $build.sha256) { throw 'Installer checksum mismatch' }
        $sigInfo = Assert-BinarySignature $file (Split-Path $file -Leaf)
        $installers += @{ version = $build.version; file = $file; signing = $sigInfo }
    }

    # Inspect the actual compressed payload, including the Microsoft-signed
    # offline runtime, rather than inferring it from the Tauri configuration.
    $extracted = Join-Path $temporary 'Extracted installer'
    & $sevenZip x $installers[0].file "-o$extracted" '-y' | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Cannot inspect NSIS payload' }
    $webviews = @(Get-ChildItem $extracted -Recurse -File | Where-Object { $_.Name -match 'WebView2.*\.exe$' -and $_.Length -gt 10MB })
    if ($webviews.Count -ne 1) { throw 'Expected one embedded offline WebView2 runtime installer' }
    $webviewSignature = Get-AuthenticodeSignature $webviews[0].FullName
    if ($webviewSignature.Status -ne 'Valid' -or $webviewSignature.SignerCertificate.Subject -notmatch 'Microsoft') { throw 'Embedded WebView2 installer is not trusted Microsoft software' }

    $settings = Join-Path ([Environment]::GetFolderPath('ApplicationData')) $metadata.identifier
    New-Item -ItemType Directory -Path $settings -Force | Out-Null
    $sentinel = Join-Path $settings 'installer-test-preserve.txt'
    Set-Content $sentinel 'preserve user settings'

    foreach ($build in $installers) {
        # NSIS requires the unquoted /D= destination to be the last argument.
        $process = Start-Process -FilePath $build.file -ArgumentList "/S /D=$installation" -Wait -PassThru
        if ($process.ExitCode -ne 0) { throw "Installer returned $($process.ExitCode)" }
        $installed = $true
        if (!(Test-Path (Join-Path $installation 'dioptas-desktop.exe'))) { throw 'Application was not installed' }
        $entry = Get-ItemProperty $registry
        if ($entry.DisplayVersion -ne $build.version) { throw 'Installed version registration is incorrect' }
        if ((Get-Item (Join-Path $installation 'dioptas-desktop.exe')).VersionInfo.ProductVersion -ne $build.version) { throw 'Application executable version does not match the installer' }
        if (!(Test-Path $sentinel)) { throw 'Installation or upgrade removed user settings' }
        $links = @(Get-ChildItem ([Environment]::GetFolderPath('StartMenu')) -Filter '*.lnk' -Recurse | Where-Object { $_.BaseName -eq $metadata.productName })
        if ($links.Count -lt 1) { throw 'Start menu shortcut is missing' }
        $binarySignatures = @{}
        foreach ($name in @('dioptas-desktop.exe', 'dioptas-processor.exe')) {
            $binarySignatures[$name] = Assert-BinarySignature (Join-Path $installation $name) $name
        }
        $report = Join-Path $temporary ("installed-$($build.version).json")
        & $node $smokeScript $installation $report
        if ($LASTEXITCODE -ne 0) { throw 'Installed processor/WebView2 checks failed' }
        $receipts += @{ version = $build.version; registration = $true; startMenuShortcut = $true; installerSignature = $build.signing; binarySignatures = $binarySignatures; runtime = (Get-Content $report -Raw | ConvertFrom-Json) }
    }

    if ($installers.Count -gt 1) {
        $ignored = Start-Process -FilePath $installers[0].file -ArgumentList "/S /D=$installation" -Wait -PassThru
        if ((Get-ItemProperty $registry).DisplayVersion -ne $installers[-1].version) { throw 'Silent downgrade replaced the newer application' }
        if ((Get-Item (Join-Path $installation 'dioptas-desktop.exe')).VersionInfo.ProductVersion -ne $installers[-1].version) { throw 'Silent downgrade replaced the newer executable' }
    }
    $uninstaller = Join-Path $installation 'uninstall.exe'
    $process = Start-Process -FilePath $uninstaller -ArgumentList '/S' -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw 'Uninstaller failed' }
    for ($i = 0; $i -lt 300; $i++) {
        if (!(Test-Path $registry) -and !(Test-Path (Join-Path $installation 'dioptas-desktop.exe'))) { break }
        Start-Sleep -Milliseconds 100
    }
    if ((Test-Path $registry) -or (Test-Path (Join-Path $installation 'dioptas-desktop.exe'))) { throw 'Uninstall left the application or registration behind' }
    foreach ($link in $links) { if (Test-Path $link.FullName) { throw 'Uninstall left a shortcut behind' } }
    if (!(Test-Path $sentinel)) { throw 'Silent uninstall removed user settings' }
    $installed = $false
    @{ ok = $true; published = $false; signing = $metadata.signing; signingPolicy = $metadata.signingPolicy; signer = $observedSigner; offlineWebView2Payload = @{ bytes = $webviews[0].Length; signature = 'Microsoft; Valid' }; installedVersions = $receipts; upgrade = ($receipts.Count -gt 1); downgradeBlocked = ($receipts.Count -gt 1); uninstall = $true; userSettingsPreserved = $true } |
        ConvertTo-Json -Depth 25 | Set-Content (Join-Path $output 'verification.json') -Encoding utf8
    Remove-Item $sentinel
} finally {
    if ($installed -and (Test-Path (Join-Path $installation 'uninstall.exe'))) {
        Start-Process -FilePath (Join-Path $installation 'uninstall.exe') -ArgumentList '/S' -Wait | Out-Null
    }
    Copy-Item (Join-Path $temporary '*.log') $output -ErrorAction SilentlyContinue
    Set-Location $originalDirectory
    [Environment]::CurrentDirectory = $originalProcessDirectory
    Remove-Item $temporary -Recurse -Force -ErrorAction SilentlyContinue
}
