# Monta o zip do bot em Rust para o app que JÁ EXISTE na Square Cloud com runtime Node.js
# (o mesmo app do bot em Node, sem cargo lá). Leva o binário Linux pronto (musl, estático),
# que o CI gera no job binario-linux:
#   gh run download -R DevFoxyApollyon/althea-rs -n althea-linux-musl -D target\linux
#   .\scripts\pacote-bot-node.ps1                (usa target\linux\althea e ..\althea\.env)
#
# O Node só inicia o binário (iniciar.js). Só monta o zip: não sobe nada, não liga o bot e não
# mexe no banco. O zip contém segredos: não compartilhe nem suba no git.
param(
    [string]$Env = '',
    [string]$Binario = '',
    [string]$Saida = '',
    [string]$Subdominio = 'althea-denuncias',
    [int]$Memoria = 3000
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$raiz = Split-Path -Parent $PSScriptRoot
if (-not $Saida) { $Saida = Join-Path $raiz 'althea-bot-squarecloud-node.zip' }
if (-not $Binario) { $Binario = Join-Path $raiz 'target\linux\althea' }
if (-not (Test-Path $Binario)) { throw "Binário Linux não encontrado: $Binario (baixe do CI, veja o topo do script)" }
$cabeca = [IO.File]::ReadAllBytes($Binario)[0..3]
if (-not ($cabeca[0] -eq 0x7F -and $cabeca[1] -eq 0x45 -and $cabeca[2] -eq 0x4C -and $cabeca[3] -eq 0x46)) {
    throw "$Binario não é um binário Linux (ELF)"
}
if (-not $Env) { $Env = Join-Path (Split-Path -Parent $raiz) 'althea\.env' }
if (-not (Test-Path $Env)) { throw "Arquivo .env não encontrado: $Env" }

function Read-Chaves([string]$arquivo) {
    $valores = @{}
    foreach ($linha in [IO.File]::ReadAllLines($arquivo)) {
        if ($linha -match '^\s*([A-Z0-9_]+)\s*=(.*)$') { $valores[$Matches[1]] = $Matches[2].Trim() }
    }
    return $valores
}

# O que o bot precisa para ligar (só os nomes aparecem aqui, nunca os valores).
$env_ = Read-Chaves $Env
$obrigatorias = @('DISCORD_TOKEN', 'MONGODB_URI', 'SECONDARY_DB_URI', 'CLIENT_ID', 'CLIENT_SECRET', 'SESSION_SECRET', 'OWNER_DISCORD_ID')
$faltam = $obrigatorias | Where-Object { -not $env_[$_] }
if ($faltam) { throw "Faltam no .env: $($faltam -join ', ')" }
$recomendadas = @('GUILD_ID', 'PONTE_SAMP_ATIVA', 'PONTE_CHAVE_MESTRA', 'SUPORTE_BOT_ID', 'BOT_ALVO_ID')
$semValor = $recomendadas | Where-Object { -not $env_[$_] }
if ($semValor) { Write-Warning "Sem $($semValor -join ', ') no .env: o bot liga, mas sem essas partes." }

$url = "https://$Subdominio.squareweb.app"
$app = @(
    'DISPLAY_NAME=Althea',
    'DESCRIPTION=Bot e portal de denúncias do Brasil Roleplay (Rust)',
    'MAIN=iniciar.js',
    "MEMORY=$Memoria",
    'VERSION=recommended',
    "SUBDOMAIN=$Subdominio",
    'AUTORESTART=true'
)
$pacote = @('{', '  "name": "althea",', '  "version": "2.0.0",', '  "private": true,', '  "main": "iniciar.js",', '  "scripts": { "start": "node iniciar.js" }', '}')

if (Test-Path $Saida) { Remove-Item $Saida -Force }
$zip = [IO.Compression.ZipFile]::Open($Saida, [IO.Compression.ZipArchiveMode]::Create)
function Write-Entrada($zip, [string]$nome, [string[]]$linhas) {
    $entrada = $zip.CreateEntry($nome)
    $escritor = New-Object IO.StreamWriter($entrada.Open(), (New-Object Text.UTF8Encoding($false)))
    $escritor.NewLine = "`n"
    foreach ($l in $linhas) { $escritor.WriteLine($l) }
    $escritor.Dispose()
}
try {
    # Só as telas do site (o /admin vai dentro do binário).
    $publico = Join-Path $raiz 'web\public'
    $arquivos = @(Get-ChildItem -Path $publico -Recurse -File -Force)
    foreach ($a in $arquivos) {
        $nome = 'web/public/' + $a.FullName.Substring($publico.Length + 1).Replace('\', '/')
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $a.FullName, $nome, [IO.Compression.CompressionLevel]::Optimal)
    }
    $e = [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, (Resolve-Path $Binario), 'althea', [IO.Compression.CompressionLevel]::Optimal)
    # Permissão de execução no Linux (rwxr-xr-x), além do chmod do iniciar.js.
    $e.ExternalAttributes = [int](0x81ED -shl 16)
    [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, (Join-Path $PSScriptRoot 'iniciar.js'), 'iniciar.js', [IO.Compression.CompressionLevel]::Optimal)
    Write-Entrada $zip 'package.json' $pacote
    Write-Entrada $zip 'squarecloud.app' $app
    # O .env inteiro (comentários inclusive), trocando só o que é da hospedagem.
    $trocadas = '^\s*(SITE_URL|SITE_PORT|PORT|LOG_FORMATO|LOG_HORA|RUST_LOG|ALTHEA_REGISTRAR_COMANDOS|ALTHEA_SITE_DIR)\s*='
    $linhas = @([IO.File]::ReadAllLines($Env) | Where-Object { $_ -notmatch $trocadas }) + @(
        "SITE_URL=$url", 'PORT=80', 'LOG_FORMATO=texto', 'LOG_HORA=0', 'RUST_LOG=info',
        # Registrar comandos é decisão do passo 6 do checklist, nunca automático.
        'ALTHEA_REGISTRAR_COMANDOS=0'
    )
    Write-Entrada $zip '.env' $linhas
} finally {
    $zip.Dispose()
}

$kb = [math]::Round((Get-Item $Saida).Length / 1KB)
Write-Output "Zip pronto: $Saida ($kb KB, $($arquivos.Count + 5) arquivos)"
Write-Output ".env do zip: copiado de $Env (SITE_URL=$url, PORT=80, ALTHEA_REGISTRAR_COMANDOS=0)"
Write-Output "Nada foi enviado. Suba como commit no app do Node (o runtime fica Node.js)."
