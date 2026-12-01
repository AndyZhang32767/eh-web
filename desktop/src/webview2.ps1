$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$folder = Join-Path ([IO.Path]::GetTempPath()) ('eh-web-webview2-' + [guid]::NewGuid())
$installer = Join-Path $folder 'MicrosoftEdgeWebview2Setup.exe'
New-Item -ItemType Directory -Path $folder | Out-Null
try {
    Invoke-WebRequest -UseBasicParsing -TimeoutSec 90 `
        -Uri 'https://go.microsoft.com/fwlink/p/?LinkId=2124703' -OutFile $installer
    $signature = Get-AuthenticodeSignature -LiteralPath $installer
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.GetNameInfo('SimpleName', $false) -ne 'Microsoft Corporation') {
        throw 'The WebView2 installer signature could not be verified.'
    }
    $setup = Start-Process -FilePath $installer -ArgumentList '/silent', '/install' -WindowStyle Hidden -Wait -PassThru
    if ($setup.ExitCode -ne 0) { throw "WebView2 installer exited with code $($setup.ExitCode)." }
} finally {
    Remove-Item -LiteralPath $installer -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $folder -ErrorAction SilentlyContinue
}
