$ErrorActionPreference = 'Stop'

$packageArgs = @{
  packageName    = 'wordhunter'
  fileType       = 'exe'
  url64bit       = 'https://github.com/Ironship/WordHunter/releases/download/WordHunter1.1.6/Word.Hunter.Setup.exe'
  checksum64     = 'd18b1ba7dae7b4ec3afe1895d9531629154da424ad7e028af9b01cac5c0d775f'
  checksumType64 = 'sha256'
  silentArgs     = '/S'
  validExitCodes = @(0)
}

Install-ChocolateyPackage @packageArgs
