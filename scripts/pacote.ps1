# Monta o zip da althea-api para a Square Cloud:  .\scripts\pacote.ps1
#
# App separado do bot em Node. O zip leva o projeto sem target/ (a Square Cloud compila com
# cargo) e o MESMO .env do bot (../althea/.env), mais LOG_FORMATO=json. Sem o bot ao lado,
# usa o .env desta pasta.
# O zip contém segredos: não compartilhe nem suba no git.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$raiz = Split-Path -Parent $PSScriptRoot
$saida = Join-Path $raiz 'althea-rs-squarecloud.zip'
$necessarias = @('SECONDARY_DB_URI', 'PONTE_SAMP_ATIVA', 'PONTE_CHAVE_MESTRA', 'PONTE_GM_RUST_SEGREDO')

function Read-Chaves([string]$arquivo) {
    $valores = @{}
    if (Test-Path $arquivo) {
        foreach ($linha in [IO.File]::ReadAllLines($arquivo)) {
            if ($linha -match '^\s*([A-Z0-9_]+)\s*=(.*)$') { $valores[$Matches[1]] = $Matches[2].Trim() }
        }
    }
    return $valores
}

$envBot = Join-Path (Split-Path -Parent $raiz) 'althea\.env'
$arquivoEnv = if (Test-Path $envBot) { $envBot } else { Join-Path $raiz '.env' }
$env_ = Read-Chaves $arquivoEnv
if (-not $env_['SECONDARY_DB_URI']) { throw 'Defina SECONDARY_DB_URI no .env (veja .env.example).' }
$faltam = $necessarias | Where-Object { -not $env_[$_] }
if ($faltam) { Write-Warning "Sem $($faltam -join ', ') no .env: a API sobe, mas a ponte fica desligada ou sem chave." }

$config = Read-Chaves (Join-Path $raiz 'squarecloud.app')
if (-not $config['SUBDOMAIN']) { throw 'Defina SUBDOMAIN em squarecloud.app.' }
$url = "https://$($config['SUBDOMAIN']).squareweb.app"

# Fora do zip: compilação, git, segredos, zips e o que só serve para Docker/CI.
$fora = '^(target|\.git|\.github)(/|$)|^\.env$|\.zip$|^Dockerfile$|^\.dockerignore$'

if (Test-Path $saida) { Remove-Item $saida -Force }
$zip = [IO.Compression.ZipFile]::Open($saida, [IO.Compression.ZipArchiveMode]::Create)
try {
    $arquivos = Get-ChildItem -Path $raiz -Recurse -File -Force | Where-Object {
        $relativo = $_.FullName.Substring($raiz.Length + 1).Replace('\', '/')
        $relativo -notmatch $fora
    }
    foreach ($a in $arquivos) {
        # Caminho com "/" para a Square Cloud (Linux) abrir certo.
        $nome = $a.FullName.Substring($raiz.Length + 1).Replace('\', '/')
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $a.FullName, $nome, [IO.Compression.CompressionLevel]::Optimal)
    }
    # O .env inteiro, linha por linha (comentários inclusive), mais o formato do log.
    $linhas = @([IO.File]::ReadAllLines($arquivoEnv) | Where-Object { $_ -notmatch '^\s*(LOG_FORMATO|RUST_LOG)\s*=' }) + @('LOG_FORMATO=json', 'RUST_LOG=info')
    $entrada = $zip.CreateEntry('.env')
    $escritor = New-Object IO.StreamWriter($entrada.Open(), (New-Object Text.UTF8Encoding($false)))
    $escritor.NewLine = "`n"
    foreach ($l in $linhas) { $escritor.WriteLine($l) }
    $escritor.Dispose()
} finally {
    $zip.Dispose()
}

$kb = [math]::Round((Get-Item $saida).Length / 1KB)
Write-Output "Zip pronto: $saida ($kb KB, $($arquivos.Count + 1) arquivos)"
Write-Output ".env do zip: copiado de $arquivoEnv"
Write-Output "Endereço: $url (teste: $url/saude)"
Write-Output "No bot em Node: PONTE_GM_RUST_URL=$url no .env (e PONTE_GM_RUST_CONEXOES para começar por uma gamemode)."
