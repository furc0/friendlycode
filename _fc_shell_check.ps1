Set-Location d:\AICODINGMAP\app\src-tauri
cargo test 2>&1 | Out-File -Encoding utf8 d:\AICODINGMAP\_fc_test.log
Write-Host "EXIT=$LASTEXITCODE"
