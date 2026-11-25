$env:Path = "$env:USERPROFILE\.cargo\bin;" + $env:Path
Set-Location d:\AICODINGMAP\_review_scratch
& cargo run --quiet 2>&1 | Out-File -Encoding utf8 d:\AICODINGMAP\_review_scratch_run.log
exit $LASTEXITCODE
