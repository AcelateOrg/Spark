# Run from the repository root with PowerShell 7 and WiX 4.
param([Parameter(Mandatory)][string]$Version, [switch]$PackageOnly)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
New-Item -ItemType Directory -Force target, dist | Out-Null
if (!$PackageOnly) {
    $rc = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\rc.exe" |
        Sort-Object FullName -Descending | Select-Object -First 1
    if (!$rc) { throw 'Windows SDK resource compiler required' }
    '1 ICON "crates/spark-editor/assets/spark.ico"' | Set-Content target/editor.rc -Encoding ascii
    & $rc.FullName /nologo /fo target/editor.res target/editor.rc
    cargo build --locked --release -p spark-cli
    cargo rustc --locked --release -p spark-editor --features gui --bin spark-editor -- -C "link-arg=$PWD\target\editor.res"
}
wix build tools/distribution/editor.wxs -arch x64 -d "Version=$Version" -pdbtype none -o dist/Spark-Editor-x64.msi
