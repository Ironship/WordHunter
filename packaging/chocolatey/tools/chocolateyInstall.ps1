$ErrorActionPreference = 'Stop'

$packageArgs = @{
  packageName    = 'wordhunter'
  fileType       = 'exe'
  url64bit       = 'https://github.com/Ironship/WordHunter/releases/download/WordHunter1.2.0/Word.Hunter.Setup.exe'
  checksum64     = '496b2e2c3af92e94b91f6c669476feef7a1320ba49e3055da6ce2f1b9bc55535'
  checksumType64 = 'sha256'
  silentArgs     = '/S'
  validExitCodes = @(0)
}

Install-ChocolateyPackage @packageArgs
