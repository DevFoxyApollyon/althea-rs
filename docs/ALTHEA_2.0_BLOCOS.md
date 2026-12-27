# ALTHEA 2.0: punições, dono global e recuperação (dez/2026)

Este documento registra o que foi feito para a especificação "ALTHEA 2.0 — implementação geral",
o que já existia, o que ficou de fora e por quê.

## 1. Punições e acúmulo de ban

### Já existia
- **Acúmulo** (`ponte/troca.rs`): conta com ban do bot ainda valendo recebe um desban técnico e
  um ban novo com o **tempo que resta + o tempo novo** e os motivos juntados (até 60 letras).
  O restante vem do histórico de pedidos aplicados (`pontepedidosgm`), não da duração original.
- **Desban pelo bot** (`/desbanir` e site): encerra o ban para o acúmulo.
- **Permanente**: ban com tempo 0 não é trocado. A gamemode responde `JA_BANIDO`.
- **Desban técnico falhou**: o ban sai do jeito antigo (a gamemode soma).

### Corrigido agora
- **Desban feito direto na gamemode.** Quando o desban técnico volta com `NAO_BANIDO`, a conta já
  não estava banida (um ADM desbaniu no jogo ou o ban acabou lá). Antes o bot tratava isso como
  "desbaniu" e mandava restante + novo. Agora o ban sai **só com o tempo e o motivo novos**, e
  essa resposta conta como fim do ban no histórico: a próxima denúncia começa do zero.
- **Duas denúncias ao mesmo tempo na mesma conta.** Se já há um ban ou desban do bot a caminho
  do jogo, o segundo envio é recusado com aviso. Sem isso, as duas trocas leriam o mesmo ban
  antigo e a segunda apagaria o tempo da primeira.

### Campos novos no pedido (`pontepedidosgm`)
| Campo | Onde | O que é |
|---|---|---|
| `tempoAnterior` | ban da troca | dias que restavam do ban anterior |
| `tempoNovo` | ban da troca | dias da punição nova |
| `tempo` | todos (já existia) | total que vai para o jogo |
| `origem` | desban | `BOT_BAN_REPLACEMENT` (troca técnica) ou `ADMIN_UNBAN` (`/desbanir`, site) |

Documentos antigos não têm esses campos e continuam funcionando (leitura com padrão vazio).
Nenhuma migração é necessária.

O embed no Discord mostra: `⏱️ Punição nova: 3 dia(s) · restavam 2 · total no jogo: 5 dia(s)`.

### Estados de uma punição
O estado sai do histórico, sem campo gravado:
- **ACTIVE**: ban aplicado com tempo restante (ou permanente).
- **EXPIRED**: o tempo acabou.
- **UNBANNED_MANUALLY**: desban aplicado (`ADMIN_UNBAN`) ou `NAO_BANIDO` da gamemode.
- **SUPERSEDED**: ban trocado pela troca técnica (`BOT_BAN_REPLACEMENT`) seguido do ban novo.

### Mensagem no jogo (include 1.0.4, pasta `gamemode/`)
- O pedido de ban com acúmulo leva `tempoAnterior`, `tempoNovo` e `seloAcumulo` (selo próprio,
  fora do selo do pedido). A include 1.0.3 ignora os campos e continua funcionando.
- A 1.0.4 confere o selo e entrega por `Althea_AcumuloDoPedido(anterior, novo)` dentro de
  `Althea_Aplicar`. O ban aplicado é o `tempo` (total). Ao jogador a gamemode manda
  `ALTHEA_MSG_ACUMULO` ("[ALTHEA] Nova penalidade adicionada ao banimento existente.") e
  depois a mensagem de ban de sempre, com só os dias novos. O exemplo mostra em `Gm_Banir`.
- **Compilada** com o `pawncc` 3.10.11 (open.mp), `-E`, sem avisos: exemplo inteiro e
  `teste_cripto.pwn` (15 de 15, com o selo do acúmulo igual ao do Rust). O job `gamemode` do
  CI repete isso a cada push. Falta rodar numa gamemode de verdade no servidor de teste.

### Consulta antes de somar (include 1.0.5)
- Antes do desban técnico o bot pergunta à gamemode como a conta está e usa os dias e o motivo
  do ban que está **no jogo**. Regras em `troca::decidir_pela_consulta` e na tabela de
  `gamemode/doc/PONTE_GAMEMODE.md`.
- A resposta só vale com `diasBan`. Uma `Althea_Consultar` que responde valores fixos, uma
  gamemode sem a função ou uma include antiga seguem como antes.
- Enquanto o desban está na fila ou com a gamemode, o ban espera. Antes ele saía sozinho em 15
  minutos; com a gamemode fora do ar, o desban ia depois e o tempo antigo se perdia.

### O que ficou de fora
- **Desban por pagamento** não tem fluxo próprio no bot. Hoje é feito pelo `/desbanir`, que já
  encerra o ban para o acúmulo.

### Retenção de 30 dias (autorizada pelo dono em 27/12/2026)
- `pontepedidosgm` dura 30 dias (`retencao.rs`; antes 90). Ao ligar, os pedidos que já existem
  passam a ter no máximo mais 30 dias: nada some no mesmo dia.
- Ban com mais de 30 dias de duração: depois que o pedido some, o bot não lembra mais dele. A
  punição nova vai com `somar`, e quem soma é a gamemode. Permanente: ela responde `JA_BANIDO`.

## 2. Dono global (`OWNER_DISCORD_ID`)

### Hierarquia (`dono.rs`)
1. **OWNER**: o ID em `OWNER_DISCORD_ID`. Conferido no servidor pelo ID da sessão (site) ou da
   interação (Discord). Nome, apelido, cargo ou parâmetro do navegador não contam.
2. **GLOBAL_ADMIN**: pessoas liberadas pelo dono (`ponteacessosadmin`), abrem o painel da ponte.
3. **BRP_ADMIN**: responsável ou fundador do servidor.
4. **BRP_MODERATOR**: administrador do servidor.
5. **BRP_MEMBER**: membro sem cargo da staff.

Ninguém vira OWNER por configuração de servidor: a variável só muda na hospedagem.

### No site
- O dono vê **todos os servidores do bot**, com todos os papéis, mesmo sem ser membro ou sem
  cargo neles (`site/acesso.rs`). Onde não é membro, o site usa os dados do usuário dele.
- Os papéis vêm com `donoGlobal: true` para o site saber que o acesso é global.
- Toda validação é no servidor: as rotas usam os papéis calculados no backend.
- Administradores locais continuam vendo só os servidores em que são membros, com os cargos
  de lá.

### Comandos
- **`/owner brps [id] [pagina]`**: lista todos os BRPs (problemas primeiro, 10 por página) com
  configuração, ponte, gamemode online/total, pedidos parados e erros das últimas 24 h. Com `id`,
  mostra as credenciais da gamemode (sem segredo) e os códigos de erro do dia.
- **`/owner site [acao] [usuario]`**: estado do site (logins 24 h, falhas recentes, auditoria),
  papéis de um usuário em cada servidor, administradores globais, liberar e remover
  administrador global (com botão de confirmação) e auditoria.
- Quem não é dono recebe a recusa, e a tentativa vai para o log e para a auditoria.

> O zip sobe com `ALTHEA_REGISTRAR_COMANDOS=0`. Para o `/owner` aparecer no Discord, ligue
> `ALTHEA_REGISTRAR_COMANDOS=1` em uma subida (o bot registra os comandos em cada servidor ao
> ligar) e volte para `0` depois.

### Auditoria (`auditoriadono`, banco secundário, permanente)
Cada documento tem `usuarioId`, `dono`, `origem` (`site` ou `discord`), `operacao`, `recurso`,
`guildId`, `resultado`, `detalhes` e `em`.
- **Site**: toda alteração (POST, PUT, PATCH, DELETE) feita pelo dono, com o método, a rota, o
  servidor e o código HTTP. O corpo do pedido não é gravado, porque pode ter texto livre.
- **Discord**: cada uso do `/owner` e cada tentativa negada.

## 3. Recuperação automática

### Limites da Square Cloud
- O app roda **um processo** (`node iniciar.js`). Não há um segundo serviço permanente.
- `AUTORESTART=true` (já no zip) religa o app quando o processo sai.
- Não há health check HTTP configurável no plano atual.

### Camadas
1. **Vigia no `iniciar.js`**: o Node liga o binário e o religa quando ele cai, com espera que
   cresce (1 s, 2 s, 4 s... até 60 s). Rodou 10 minutos sem cair: a contagem zera. Mais de 8
   quedas em 15 minutos: para de tentar e sai com erro, para a Square assumir e o problema
   aparecer no painel. Saída normal (0) e parada pela hospedagem (SIGTERM) não religam. Tudo
   sai no log com `[vigia]`.
2. **Vigia de travamento no binário** (`vigia.rs`): uma tarefa marca a hora a cada 10 s e uma
   thread confere. Sem marca por mais de 2 minutos (runtime preso), o bot sai com o código 70 e
   o vigia do Node religa.
3. **Reconexão**: queda do Discord ou do MongoDB **não** reinicia o bot. O serenity e o driver
   do Mongo reconectam sozinhos, e o runtime continua rodando.
4. **Batimento** (já existia, `batimento.rs`): grava a cada minuto que está vivo. Na volta,
   registra a queda no log e na Saúde do site.

### Início seguro (já existia)
- Comandos: registrados só com `ALTHEA_REGISTRAR_COMANDOS=1`, e o registro substitui (não
  duplica).
- Eventos da gamemode: cada um é pego por um processo só (`processandoAte`) e todo efeito aguenta
  rodar de novo.
- Pedidos: o status no banco evita mandar a mesma punição duas vezes; incertos são consultados
  antes de reenviar.

## 4. Testes

| Item | Teste |
|---|---|
| A, C acúmulo com restante real | `troca::acumulo_usa_o_restante_real`, `troca::troca_no_banco` |
| B tempo novo separado | `gm::tempos_separados_no_embed` (Discord); no jogo depende da include |
| D, E desban pelo bot | `troca::desban_adm_zera_o_acumulo` |
| F desban na gamemode | `troca::desban_na_gamemode_encerra_o_ban` (com Mongo) |
| G expiração | `troca::expirado_nao_soma` |
| H permanente | `troca::permanente_preservado` |
| I substituição técnica | `troca::desfechos_do_desban_tecnico` |
| J simultâneas | `punicao::ban_a_caminho_trava_outro` |
| K falha da gamemode | `troca::desfechos_do_desban_tecnico` (desfecho Falhou) |
| L, M TTL de 30 dias | `retencao::prazos_iguais_ao_node`, `retencao::prepara_o_banco_como_o_node` |
| N, O histórico e permanentes | o histórico de pedidos dura 30 dias; permanente é protegido pela gamemode |
| Caminho completo com gamemode simulada | `ponte::teste_gamemode` (7 testes, API de verdade, com Mongo) |
| P, Q dono vê tudo | `dono::dono_tem_tudo_em_qualquer_servidor`, `owner::estado_de_cada_brp`, `owner::problemas_primeiro` |
| R, S, T permissões | `dono::hierarquia`; `/owner` confere o ID no servidor |
| U auditoria | `dono::registro_sem_segredo_e_com_quem`, `site::guild_da_query_para_auditoria` |
| V, Z queda e loop | `scripts/iniciar.test.js` (6 testes do vigia) |
| W, X Mongo e Discord | reconexão do driver e do serenity, sem teste novo |
| Y sem operação duplicada | testes já existentes da API (`resultados_ao_mesmo_tempo_gravam_um_so`) |

**Ainda não testado com o Discord de verdade:** o `/owner` e o site com a conta do dono.
