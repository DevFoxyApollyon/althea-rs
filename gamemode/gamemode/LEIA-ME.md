# Integração Althea ⇄ gamemode (para os devs do servidor)

A especificação completa está em `doc/PONTE_GAMEMODE.md`. Este arquivo é só o mapa da pasta.

| arquivo | o que é |
|---|---|
| `althea_ponte/althea_ponte.inc` | o include: busca, valida, chama `Althea_Aplicar()` e devolve o resultado |
| `althea_ponte/althea_sha256.inc` | SHA-256 e HMAC-SHA256 em Pawn puro (sem plugin e sem o aviso do `SHA256_PassHash` no open.mp) |
| `althea_ponte/althea_util.inc` | validações (nick, motivo, hex), também em Pawn puro |
| `exemplo/exemplo_gamemode.pwn` | exemplo completo com MySQL R41-4, assíncrono, sem aplicar duas vezes |
| `teste/teste_cripto.pwn` | confere o SHA-256/HMAC com os vetores oficiais (rode como filterscript no servidor de teste) |
| `teste/vetores_protocolo.json` | assinaturas e selos de exemplo, os mesmos que o bot precisa produzir |

## O que vocês precisam escrever

Só uma função, usando as funções que a gamemode já tem:

```pawn
ALTHEA_RES:Althea_Aplicar(const pedido[], ALTHEA_TIPO:tipo, conta, const nick[],
    tempo, avisos, bool:somar, const motivo[], const aprovadoPor[])
```

Ela devolve `ALTHEA_OK`, um motivo de recusa (`ALTHEA_CONTA_PROTEGIDA`, `ALTHEA_JA_BANIDO`…) ou `ALTHEA_AGUARDAR`. No caso de `ALTHEA_AGUARDAR`, a função responde depois com `Althea_Concluir()`, que é o caminho para consultas assíncronas ao banco.

## Regras de ouro

1. **Comece em modo teste** (`#define ALTHEA_MODO_TESTE (true)`).
2. Grave o `pedido` no banco **antes** de aplicar, com chave primária. Se ele já existir, devolva `ALTHEA_DUPLICADO`.
3. Nunca use o `motivo` como texto de formatação. Use sempre `%s` (ou `%e` no `mysql_format`).
4. As credenciais ficam em `scriptfiles/althea_credenciais.txt`, fora do git.
5. Para pausar tudo na hora, use `rcon althea pausar`.

A 1.0.2 foi testada com o `pawncc` 3.10.10 (sem nenhum aviso, com `-E`), o pawn-requests (`requests.inc` do repositório oficial) e o MySQL R41-4. **A 1.0.5 foi compilada** com o `pawncc` 3.10.11 do open.mp (sem nenhum aviso, com `-E`), o pawn-requests 0.11.1, o samp-stdlib 0.3.7-R2-2-1 e o MySQL R41-4: o exemplo inteiro e o `teste_cripto.pwn`, que passa 15 de 15 (inclui o selo do acúmulo). O CI do althea-rs compila e roda isso a cada mudança. Ainda falta rodar no servidor de teste, com a gamemode de vocês, antes de levar para os servidores. O `teste/vetores_protocolo.json` tem os vetores `links` (selo do link) e `acumulos` (selo do acúmulo).


## Versão 1.0.5

- **Consulta antes de somar um ban.** Quando a conta tem um ban do bot e chega uma punição nova, o Althea pergunta primeiro como a conta está no jogo (pedido `consultar`) e usa a resposta: os dias e o motivo do ban que está lá. Assim, se um ADM desbaniu e baniu de novo por conta própria, vale o ban do ADM.
- `Althea_ConcluirConsulta` ganhou dois parâmetros no fim: `diasBan` e `motivoBan`.
  - `diasBan`: dias que faltam, arredondados para cima. Conta banida com `0` é **permanente** (o bot não desbane). Conta sem ban: mande `0`.
  - `motivoBan`: o motivo do ban que está no jogo.
  ```pawn
  Althea_ConcluirConsulta(pedido, banido, preso, avisos, nome, "", conta, diasBan, motivoBan);
  ```
- **Só responda com dados reais do banco.** Sem `diasBan`, o Althea não usa a consulta para somar e segue como na 1.0.4. O exemplo agora mostra a consulta completa (`Ex_ContaConsultada`).
- Só trocar o include e recompilar não quebra nada: o código de antes continua funcionando.

## Versão 1.0.4

- **Acúmulo de ban:** quando a conta já tinha um ban do bot valendo, o Althea manda um ban com o **total** (o que restava + a punição nova). Dentro de `Althea_Aplicar`, `Althea_AcumuloDoPedido(anterior, novo)` devolve `true` nesse caso, com os dias que restavam e os dias novos. O banimento usa o `tempo` do pedido (o total). Ao jogador:
  1. mande `ALTHEA_MSG_ACUMULO` (`[ALTHEA] Nova penalidade adicionada ao banimento existente.`);
  2. depois a mensagem de ban de sempre, com só os dias **novos**.
  Não crie uma terceira mensagem. O exemplo mostra o caminho em `Gm_Banir(conta, dias, somar, motivo, diasMostrar, acumulou)`.
- Os campos `tempoAnterior`, `tempoNovo` e `seloAcumulo` ficam **fora do selo do pedido**, com selo próprio. A 1.0.3 ignora os campos e continua funcionando (só não mostra a mensagem de acúmulo). Selo errado ou números que não fecham com o `tempo`: o acúmulo é ignorado e o pedido segue.

## Versão 1.0.3

- **Link da denúncia:** cada pedido que veio de uma denúncia traz o link dela no Discord. Dentro de `Althea_Aplicar`, `Althea_LinkDoPedido(link)` copia o link (devolve 0 quando não tem). É informativo: guarde junto com a punição (o exemplo grava na coluna `link` da `althea_pedidos`) ou mostre num comando da staff. **Não vai no motivo do ban**, que continua igual. O link tem selo próprio; selo errado faz só o link ser ignorado, o pedido segue.
- **Aviso alto quando `Althea_Concluir` nunca é chamado:** no terceiro TIMEOUT seguido, o log mostra `ALERTA` com o que conferir (nome do callback, todo caminho chamando `Althea_Concluir`, ID inteiro). Nesses casos o Althea não reenvia mais sozinho: ele consulta a conta (`Althea_Consultar`) e só reenvia se a punição não pegou; sem resposta, pede conferência no jogo.
- **Gamemode lenta:** a include manda o `ALTHEA_TIMEOUT_GAMEMODE_S` ao Althea em cada busca, e o bot espera o mesmo prazo (+60 s) antes de dar o pedido como incerto. Se `Althea_Concluir` chega depois do TIMEOUT, o log mostra `AVISO: a gamemode esta lenta`: suba o prazo e baixe o lote antes do `#include`:
  ```pawn
  #define ALTHEA_TIMEOUT_GAMEMODE_S (600)
  #define ALTHEA_LOTE (3)
  #include <althea_ponte>
  ```
  Resposta atrasada não conta para o `ALERTA` dos 3 TIMEOUTs seguidos.
- Para atualizar: troque o `althea_ponte.inc` e recompile. Para guardar o link, adicione a coluna (`ALTER TABLE althea_pedidos ADD link VARCHAR(128) NOT NULL DEFAULT '';`) e o campo no `INSERT`, como no exemplo. A 1.0.2 continua funcionando com o Althea novo (só não recebe o link).

**Importante:** com a 1.0.3, ter a `public Althea_Consultar` com dados reais (banido, preso, avisos) evita o ban em dobro quando a gamemode aplica e não responde.

## Versão 1.0.2

Nenhuma pausa congela mais a integração até alguém mandar `rcon althea retomar`: a do limite por hora, a do selo inválido, a da credencial inválida e o `rcon althea pausar` duram `ALTHEA_PAUSA_S` segundos (300, 5 minutos) e a integração volta sozinha. Se o motivo continuar, pausa de novo pelo mesmo tempo. `rcon althea retomar` volta na hora. Com `#define ALTHEA_PAUSA_S (0)` fica como na 1.0.1 (só volta com o rcon). O limite padrão `ALTHEA_MAX_POR_HORA` subiu de 30 para 100. O `rcon althea status` mostra em quantos segundos a pausa acaba. Basta trocar o `althea_ponte.inc` e recompilar.

## Versão 1.0.1

Mais linhas `[Althea]` no log do servidor para achar onde um pedido trava: quando `Althea_Aplicar` é chamado, quando devolve `ALTHEA_AGUARDAR`, quando `Althea_Concluir` chega (e depois de quantos segundos), o ID recebido quando `Althea_Concluir` não reconhece o pedido, e o motivo do `TIMEOUT_GAMEMODE`. O texto da organização mandado em `Althea_Concluir` agora pode ter até 60 letras (antes era cortado em 32). O tempo para chamar `Althea_Concluir` subiu de 60 para 180 s (`ALTHEA_TIMEOUT_GAMEMODE_S`); o bot espera até 240 s. Em `desbanir` e `soltar`, o campo `avisos` agora diz quantos avisos tirar (um `/limpaaviso` por aviso; veja `Gm_TirarAvisos` no exemplo); soltar é a mesma cadeia com tempo 0. Novo tipo `consultar` (o `/desbanir` do Discord pelo ID da conta): a gamemode pode escrever `public Althea_Consultar(pedido[], conta, nick[])` e responder com `Althea_ConcluirConsulta(pedido, banido, preso, avisos, nome)`; sem ela, a consulta volta como recusada. Para os logs e o tempo de 180 s basta trocar o `althea_ponte.inc` e recompilar; o resto (tirar avisos, soltar, consultar, organização com cargo) precisa de código da gamemode, como mostra o `exemplo_gamemode.pwn`.

## Atenção: ban somado (somar = true)

Quando a conta já está banida, o Althea pede para **somar** os dias ao ban atual. Nesse caso o
`Gm_Banir` da gamemode precisa **trocar o motivo do ban pelo motivo novo** que chega no pedido.
Se só somar os dias, o jogador fica banido pelo motivo antigo (ex.: banido por RUSH, depois por
KOS + CL: o tempo soma, mas o motivo continua RUSH).

Para corrigir os bans que já foram somados com o motivo antigo: no painel da ponte (`/admin`),
aba **Pedidos e credenciais** › **Bans aplicados (corrigir motivo)**, baixe o CSV. Ele traz a conta,
o motivo certo e o ban anterior. Com ele, atualize o motivo na tabela de bans da gamemode.
