param(
    [ValidateSet('All','Dock','Panels','Widgets','Glass')]
    [string]$Area='All',
    [string]$OutputDirectory,
    [ValidateRange(10,600)][int]$TimeoutSeconds=300,
    [switch]$List
)
# The isolated fixtures of otb-qa (crates\otb-qa), each with its own data folder under the report directory: nothing
# reads or writes the user's data, takes over the taskbar or changes Windows settings. Reads summary.json first.
$ErrorActionPreference='Stop'
# cargo reports progress on stderr, which Windows PowerShell 5.1 turns into errors under 'Stop': only the exit code counts.
function Invoke-Cargo {
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & cargo @args 2>&1 | ForEach-Object { [string]$_ } | Out-Host } finally { $ErrorActionPreference = $previous }
    if ($LASTEXITCODE -ne 0) { throw ('cargo ' + $args[0] + ' failed') }
}
$root=Split-Path -Parent $PSScriptRoot
$areas=[ordered]@{
    Dock=@(@{name='dock-self-test';args=@('dock-preview','--self-test')})
    Panels=@(@{name='captures';args=@('captures','{out}')})
    Widgets=@(@{name='widget-host';args=@('widget-host','{out}')})
    Glass=@(@{name='g2-vs-circle';args=@('phase1-samples','--out','{out}')})
}
if($List){$areas.GetEnumerator()|ForEach-Object {$_.Key+': '+(($_.Value|ForEach-Object {$_.name}) -join ', ')};return}
$fixtures=if($Area -eq 'All'){@($areas.Values|ForEach-Object {$_})}else{@($areas[$Area])}
Invoke-Cargo build --locked -p otb-qa --manifest-path (Join-Path $root 'Cargo.toml')
$qa=Join-Path $root 'target\debug\otb-qa.exe'
if(-not $OutputDirectory){$OutputDirectory=Join-Path $root ('.qa-data\ui-'+[Guid]::NewGuid().ToString('N'))}
$OutputDirectory=[IO.Path]::GetFullPath($OutputDirectory)
if(Test-Path -LiteralPath $OutputDirectory){throw ('Use a new report directory: '+$OutputDirectory)}
New-Item -ItemType Directory -Path $OutputDirectory|Out-Null
$previous=$env:ONETASKBAR_DATA_FOLDER
$results=[Collections.Generic.List[object]]::new()
$failure=$null
try{
    foreach($fixture in $fixtures){
        $folder=Join-Path $OutputDirectory $fixture.name
        New-Item -ItemType Directory -Path (Join-Path $folder 'data')|Out-Null
        $env:ONETASKBAR_DATA_FOLDER=Join-Path $folder 'data'
        $arguments=@($fixture.args|ForEach-Object {$_.Replace('{out}',$folder)})
        $timer=[Diagnostics.Stopwatch]::StartNew()
        $log=Join-Path $folder 'output.txt'
        $process=Start-Process -FilePath $qa -ArgumentList $arguments -RedirectStandardOutput $log -RedirectStandardError (Join-Path $folder 'errors.txt') -WindowStyle Hidden -PassThru
        # The handle is read now, or a process started this way reports no exit code once it ended.
        $null=$process.Handle
        $done=$process.WaitForExit($TimeoutSeconds*1000)
        if(-not $done){Stop-Process -Id $process.Id -ErrorAction SilentlyContinue}
        $passed=$done -and $process.ExitCode -eq 0
        $results.Add([pscustomobject]@{fixture=$fixture.name;passed=[bool]$passed;seconds=[Math]::Round($timer.Elapsed.TotalSeconds,2);output=$log})
        if(-not $passed){$failure='Fixture failed: '+$fixture.name+'; details: '+$log;break}
        Write-Output ($fixture.name+': passed')
    }
}finally{
    $env:ONETASKBAR_DATA_FOLDER=$previous
    [ordered]@{passed=-not $failure;executable=$qa;results=$results.ToArray()}|ConvertTo-Json -Depth 4|Set-Content -LiteralPath (Join-Path $OutputDirectory 'summary.json') -Encoding utf8
}
if($failure){throw $failure}
Write-Output ('Report: '+(Join-Path $OutputDirectory 'summary.json'))
