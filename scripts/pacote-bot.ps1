# Variante para o app que JÁ EXISTE na Square Cloud com runtime Node.js (sem cargo lá): veja
# scripts/pacote-bot-node.ps1, que leva o binário Linux pronto.
#
# Monta o zip do BOT INTEIRO em Rust (althea-bot: Discord, site, jobs e API da gamemode) para
# trocar o app do Node na Square Cloud:
#   .\scripts\pacote-bot.ps1                      (usa ..\althea\.env, o do bot em Node)
#   .\scripts\pacote-bot.ps1 -Env C:\caminho\.env -Saida C:\caminho\pacote.zip
#
# Só monta o zip: não sobe nada, não liga o bot e não mexe no banco. A troca segue
# docs/TROCA_SQUARECLOUD.md, passo a passo, com autorização do dono.
#
# O zip leva o projeto sem target/ (a Square Cloud compila com cargo), as telas (web/), um
# squarecloud.app próprio do bot e o .env da hospedagem: igual ao do Node, com o endereço público
# do site, PORT=80, log em texto e SEM registrar comandos (ALTHEA_REGISTRAR_COMANDOS=0).
# O zip contém segredos: não compartilhe nem suba no git.
param(
    [string]$Env = '',
    [string]$Saida = '',
    [string]$Subdominio = 'althea-denuncias',
    [int]$Memoria = 3000
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$raiz = Split-Path -Parent $PSScriptRoot
if (-not $Saida) { $Saida = Join-Path $raiz 'althea-bot-squarecloud.zip' }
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
    'RUNTIME=rust',
    'MAIN=crates/althea-bot/src/main.rs',
    'START=cargo run --release --locked -p althea-bot --bin althea',
    "MEMORY=$Memoria",
    'VERSION=recommended',
    "SUBDOMAIN=$Subdominio",
    'AUTORESTART=true'
)

# Fora do zip: compilação, git, segredos, zips, o squarecloud.app da API e o que é só de Docker/CI.
$fora = '^(target|\.git|\.github|fixtures)(/|$)|^\.env|\.zip$|^Dockerfile$|^\.dockerignore$|^squarecloud\.app$|^\.althea-saida$'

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
    $arquivos = Get-ChildItem -Path $raiz -Recurse -File -Force | Where-Object {
        $relativo = $_.FullName.Substring($raiz.Length + 1).Replace('\', '/')
        $relativo -notmatch $fora
    }
    foreach ($a in $arquivos) {
        # Caminho com "/" para a Square Cloud (Linux) abrir certo.
        $nome = $a.FullName.Substring($raiz.Length + 1).Replace('\', '/')
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $a.FullName, $nome, [IO.Compression.CompressionLevel]::Optimal)
    }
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
Write-Output "Zip pronto: $Saida ($kb KB, $($arquivos.Count + 2) arquivos)"
Write-Output ".env do zip: copiado de $Env (SITE_URL=$url, PORT=80, ALTHEA_REGISTRAR_COMANDOS=0)"
Write-Output "Nada foi enviado. Siga docs/TROCA_SQUARECLOUD.md para a troca."
