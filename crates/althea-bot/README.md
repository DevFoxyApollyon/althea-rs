# althea-bot

App único do ALTHEA 2.0 (binário `althea`): bot no Discord (serenity + poise), site e API da
gamemode no mesmo processo, como o `index.js` do bot em Node.

Já portado: `/status` (com os botões e o alerta no Log Admin), as telas do site (`web/public`)
e a API da gamemode. O resto, comando por comando, está em `../../MIGRACAO.md`.

Variáveis além das da `althea-api`: `DISCORD_TOKEN`, `MONGODB_URI`, `GUILD_ID` e
`ALTHEA_REGISTRAR_COMANDOS=1` (só com um bot de teste: com o token de produção, registrar
apaga os comandos do bot em Node). `ALTHEA_SITE_DIR` troca a pasta do site (padrão `web/public`).
