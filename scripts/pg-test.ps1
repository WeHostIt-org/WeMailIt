<#
.SYNOPSIS
  A local PostgreSQL 18 for WeMailIt's tests (Windows). See docs/development.md,
  "Testing With PostgreSQL".

.DESCRIPTION
  start  Create the data directory on first use (scram-sha-256, a generated
         password that is never printed), then start the server on
         127.0.0.1:55432 only. Durability is switched off (fsync=off): test
         data only. The data directory and the password file are restricted
         to the current Windows user (checked again at every start).
  env    Print the two lines that point the tests at this server. The port is
         read from the running server's postmaster.pid, so the lines never
         point at another server that happens to use the port.
  status Show whether the server runs.
  stop   Stop the server (fast shutdown).
  reset  Drop every test schema (t<time>_<pid>_<n>_...) left behind.

  Variables:
    WEMAILIT_PG_BIN   PostgreSQL's bin directory (default G:\pg18\pgsql\bin)
    WEMAILIT_PG_DATA  data directory (default G:\wmi-tmp\pg18-test)
    WEMAILIT_PG_PORT  port on 127.0.0.1 for start (default 55432)

.EXAMPLE
  .\scripts\pg-test.ps1 start
  .\scripts\pg-test.ps1 env | Invoke-Expression
  $env:WEMAILIT_REQUIRE_PG = '1'; cargo test -p wemailit-sql --all-features
  .\scripts\pg-test.ps1 stop
#>
param(
    [Parameter(Position = 0)]
    [ValidateSet('start', 'env', 'status', 'stop', 'reset')]
    [string]$Command = 'start'
)

$ErrorActionPreference = 'Stop'

$Bin = if ($env:WEMAILIT_PG_BIN) { $env:WEMAILIT_PG_BIN } else { 'G:\pg18\pgsql\bin' }
$Data = if ($env:WEMAILIT_PG_DATA) { $env:WEMAILIT_PG_DATA } else { 'G:\wmi-tmp\pg18-test' }
# Beside the data directory (initdb needs an empty directory), never printed.
$PasswordFile = "$Data.password"
$Port = if ($env:WEMAILIT_PG_PORT) { [int]$env:WEMAILIT_PG_PORT } else { 55432 }
# DOMAIN\user, as icacls needs it (USERNAME alone can name a different,
# local account).
$Me = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name

function Tool([string]$Name) {
    $path = Join-Path $Bin "$Name.exe"
    if (-not (Test-Path $path)) {
        throw "$path not found; set WEMAILIT_PG_BIN to PostgreSQL 18's bin directory"
    }
    return $path
}

function Test-Initialized {
    return (Test-Path (Join-Path $Data 'PG_VERSION'))
}

function Test-Running {
    # Before the first start there is nothing to ask pg_ctl about (and its
    # stderr would turn into a terminating error under Windows PowerShell
    # 5.1 with ErrorActionPreference Stop).
    if (-not (Test-Initialized)) { return $false }
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & (Tool 'pg_ctl') -D $Data status 2>&1 | Out-Null
        return ($LASTEXITCODE -eq 0)
    } finally {
        $ErrorActionPreference = $previous
    }
}

# The port of the server that runs from THIS data directory (line 4 of
# postmaster.pid), or an error when it does not run.
function Get-RunningPort {
    if (-not (Test-Running)) {
        throw "the test server in $Data is not running; run .\scripts\pg-test.ps1 start"
    }
    $lines = @(Get-Content -LiteralPath (Join-Path $Data 'postmaster.pid') -TotalCount 4)
    if ($lines.Count -lt 4 -or $lines[3] -notmatch '^\d+$') {
        throw "cannot read the port from $Data\postmaster.pid"
    }
    return [int]$lines[3]
}

function Test-PortFree([int]$Number) {
    $listener = New-Object System.Net.Sockets.TcpListener ([System.Net.IPAddress]::Loopback), $Number
    try {
        $listener.Start()
        return $true
    } catch {
        return $false
    } finally {
        $listener.Stop()
    }
}

# Only the current user (full control, inherited by everything inside): no
# other local account may edit pg_hba.conf or postgresql.conf.
function Protect-Path([string]$Path, [string]$Rights) {
    & icacls $Path /inheritance:r /grant:r "${Me}:$Rights" /Q | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "icacls could not restrict $Path ($LASTEXITCODE)" }
    $acl = Get-Acl -LiteralPath $Path
    $others = @($acl.Access | Where-Object { $_.IdentityReference.Value -ne $Me })
    if ($others.Count -gt 0) {
        throw "$Path is still open to $($others[0].IdentityReference.Value)"
    }
}

function New-Password {
    $bytes = New-Object byte[] 32
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    $rng.GetBytes($bytes)
    $rng.Dispose()
    # URL-safe base64 without padding: nothing a shell or URL would mangle.
    return ([Convert]::ToBase64String($bytes)).TrimEnd('=').Replace('+', '-').Replace('/', '_')
}

function Initialize-Cluster {
    if (Test-Initialized) { return }
    if ((Test-Path $Data) -and (Get-ChildItem -Force $Data | Select-Object -First 1)) {
        throw "$Data exists but is not a PostgreSQL data directory; remove it or set WEMAILIT_PG_DATA"
    }
    New-Item -ItemType Directory -Force $Data | Out-Null
    # Restricted before anything is written into it.
    Protect-Path $Data '(OI)(CI)F'

    # UTF-8 without a BOM and without a line break, as initdb's --pwfile reads it.
    New-Item -ItemType File -Force $PasswordFile | Out-Null
    Protect-Path $PasswordFile '(R,W)'
    [System.IO.File]::WriteAllText($PasswordFile, (New-Password))

    Write-Host "Creating the test cluster in $Data"
    & (Tool 'initdb') -D $Data -U postgres -A scram-sha-256 "--pwfile=$PasswordFile" `
        --encoding=UTF8 --locale-provider=builtin --builtin-locale=C.UTF-8 --no-instructions
    if ($LASTEXITCODE -ne 0) { throw "initdb failed ($LASTEXITCODE)" }
}

# After the machine was restarted (or the server ended) without a stop, the
# data directory still holds postmaster.pid. When no postgres process of THIS
# data directory has that PID (Windows reuses PIDs, so another program, or the
# postgres of another data directory, may have it now) the file is stale and is
# removed; otherwise pg_ctl would take the server for running, or postgres
# would refuse to start beside the "other postmaster".
function Remove-StalePidFile {
    $pidFile = Join-Path $Data 'postmaster.pid'
    if (-not (Test-Path -LiteralPath $pidFile)) { return }
    $first = @(Get-Content -LiteralPath $pidFile -TotalCount 1)
    if ($first.Count -lt 1 -or $first[0] -notmatch '^\s*(\d+)\s*$') { return }
    $processId = [int]$Matches[1]
    $process = Get-CimInstance Win32_Process -Filter "ProcessId = $processId" -ErrorAction SilentlyContinue
    if ($process -and $process.Name -eq 'postgres.exe') {
        $full = [System.IO.Path]::GetFullPath($Data).TrimEnd('\')
        # The postmaster is started as postgres.exe -D "<data directory>" ..., which
        # pg_ctl writes with forward slashes.
        $line = ([string]$process.CommandLine).Replace('/', '\')
        # With its closing quote, so G:\pg-test is not taken for G:\pg-test2.
        if ($line.IndexOf("$full`"", [System.StringComparison]::OrdinalIgnoreCase) -ge 0) { return }
    }
    Write-Host "Removing the stale postmaster.pid in $Data (PID $processId is not this server)"
    Remove-Item -LiteralPath $pidFile -Force
}

# Runs pg_ctl and shows what it wrote; returns its exit code, which alone says
# whether it worked. pg_ctl writes warnings to stderr (for example "another
# server might be running; trying to start server anyway" after an unclean
# shutdown), which Windows PowerShell 5.1 turns into a terminating error under
# ErrorActionPreference Stop although the start succeeds. Its output goes to
# files, not a pipe: the server pg_ctl starts inherits pg_ctl's handles, and a
# pipe it holds would never close, so reading it would wait for the server to
# stop. Only the pg_ctl process itself is waited for (Start-Process -Wait would
# wait for the server too).
function Invoke-PgCtl([string]$Arguments) {
    $out = Join-Path $Data 'pg_ctl.out'
    $err = Join-Path $Data 'pg_ctl.err'
    $process = Start-Process -FilePath (Tool 'pg_ctl') -ArgumentList $Arguments -NoNewWindow `
        -PassThru -RedirectStandardOutput $out -RedirectStandardError $err
    # Windows PowerShell 5.1 keeps the exit code only while the handle is open.
    $null = $process.Handle
    $process.WaitForExit()
    foreach ($file in @($out, $err)) {
        # Shared reading: the server may still hold the files open.
        $stream = New-Object System.IO.FileStream $file, 'Open', 'Read', 'ReadWrite'
        $reader = New-Object System.IO.StreamReader $stream
        try {
            $text = $reader.ReadToEnd().TrimEnd()
        } finally {
            $reader.Dispose()
        }
        if ($text) { Write-Host $text }
    }
    return $process.ExitCode
}

# A command-line argument in double quotes (paths with spaces).
function QuoteArg([string]$Text) {
    return '"' + $Text.Replace('"', '\"') + '"'
}

function Quote([string]$Text) {
    return "'" + $Text.Replace("'", "''") + "'"
}

switch ($Command) {
    'start' {
        Initialize-Cluster
        # Also for a directory made by an older version of this script.
        Protect-Path $Data '(OI)(CI)F'
        Protect-Path $PasswordFile '(R,W)'
        Remove-StalePidFile
        if (Test-Running) {
            Write-Host "Already running on 127.0.0.1:$(Get-RunningPort)"
        } else {
            if (-not (Test-PortFree $Port)) {
                throw "127.0.0.1:$Port is in use by another program; set WEMAILIT_PG_PORT to a free port"
            }
            $options = "-p $Port -h 127.0.0.1 -c fsync=off -c synchronous_commit=off " +
                "-c full_page_writes=off -c max_connections=200 -c max_locks_per_transaction=512 " +
                "-c shared_buffers=64MB"
            $log = Join-Path $Data 'server.log'
            $code = Invoke-PgCtl "-D $(QuoteArg $Data) -l $(QuoteArg $log) -w -o $(QuoteArg $options) start"
            if ($code -ne 0) { throw "pg_ctl start failed ($code); see $Data\server.log" }
            Write-Host "Running on 127.0.0.1:$(Get-RunningPort)"
        }
        Write-Host 'Point the tests at it with:  .\scripts\pg-test.ps1 env | Invoke-Expression'
    }
    'env' {
        $running = Get-RunningPort
        $url = "postgres://postgres@127.0.0.1:$running/postgres?sslmode=disable"
        "`$env:WEMAILIT_TEST_DATABASE_URL=$(Quote $url)"
        "`$env:WEMAILIT_TEST_DATABASE_PASSWORD_FILE=$(Quote $PasswordFile)"
    }
    'status' {
        if (-not (Test-Initialized)) {
            Write-Host "No test cluster in $Data yet; run start"
            exit 3
        }
        $previous = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        & (Tool 'pg_ctl') -D $Data status
        $code = $LASTEXITCODE
        $ErrorActionPreference = $previous
        exit $code
    }
    'stop' {
        if (Test-Running) {
            $code = Invoke-PgCtl "-D $(QuoteArg $Data) stop -m fast -w"
            if ($code -ne 0) { throw "pg_ctl stop failed ($code)" }
        } else {
            Write-Host 'Not running'
        }
    }
    'reset' {
        $running = Get-RunningPort
        if (-not (Test-Path $PasswordFile)) { throw "$PasswordFile is missing; run start first" }
        $sql = 'DO $$ DECLARE s text; BEGIN FOR s IN SELECT nspname FROM pg_namespace ' +
            "WHERE nspname ~ '^t[0-9]+_[0-9]+_[0-9]+_' LOOP EXECUTE format('DROP SCHEMA %I CASCADE', s); " +
            'END LOOP; END $$'
        try {
            # For psql only, never printed; removed again whatever happens
            # ($env: changes last for the whole PowerShell session).
            $env:PGPASSWORD = [System.IO.File]::ReadAllText($PasswordFile).TrimEnd("`r", "`n")
            & (Tool 'psql') -h 127.0.0.1 -p $running -U postgres -d postgres -v ON_ERROR_STOP=1 -q -c $sql
            if ($LASTEXITCODE -ne 0) { throw "psql failed ($LASTEXITCODE)" }
        } finally {
            Remove-Item Env:PGPASSWORD -ErrorAction SilentlyContinue
        }
        Write-Host 'Dropped all test schemas'
    }
}
