[CmdletBinding()]
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [ValidateNotNullOrEmpty()]
    [string]$Path
)

try {
    $json = Get-Content -LiteralPath $Path -Raw -Encoding UTF8 -ErrorAction Stop
} catch {
    throw 'Could not read the Google OAuth JSON file. Check the path and file permissions.'
}

try {
    $client = (ConvertFrom-Json -InputObject $json -ErrorAction Stop).installed
} catch {
    throw 'Could not parse the Google OAuth JSON file.'
}

$clientId = $client.client_id
$clientSecret = $client.client_secret
if ($clientId -isnot [string] -or [string]::IsNullOrWhiteSpace($clientId) -or
    $clientSecret -isnot [string] -or [string]::IsNullOrWhiteSpace($clientSecret)) {
    throw 'Use the JSON downloaded for a Google Desktop app OAuth client. It must contain installed.client_id and installed.client_secret.'
}

$env:JMAIL_GOOGLE_CLIENT_ID = $clientId
$env:JMAIL_GOOGLE_CLIENT_SECRET = $clientSecret
Write-Output 'Google OAuth is configured for this PowerShell session.'
