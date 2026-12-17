const raiz = process.argv[2];
const d = require(raiz + '/services/ponteSamp/discordGm.js');
const montar = d.montarMensagemGm || d._montarMensagemGm;
const P = '65f0a0a0a0a0a0a0a0a0a0a0';
const A1 = '65f0a0a0a0a0a0a0a0a0a0b1', A2 = '65f0a0a0a0a0a0a0a0a0a0b2', A3 = '65f0a0a0a0a0a0a0a0a0a0b3';
const base = (extra) => ({ _id: P, status: 'aceita', alvos: [], msgDiscord: { acusado: 'Fulano 1039', link: 'https://discord.com/channels/1/2/3' }, aceitoPor: { nome: 'joao' }, alertaAceite: '', mensagens: {}, executor: '', aplicadaPor: {}, ...extra });
const alvo = (id, x) => ({ _id: id, contaId: '1039', nick: '', cmd: 'ban', tempo: 3, avisos: 1, regra: 'SAAV: Banimento', motivo: 'saav', sugestao: '', removido: false, ...x });
const casos = [
  ['espera simples', base({ alvos: [alvo(A1)] }), [], { gm: { modoTeste: false } }, {}],
  ['espera teste e fora da tabela', base({ alvos: [alvo(A1, { regra: '', motivo: 'saaav', sugestao: 'SAAV' }), alvo(A2, { contaId: '', nick: 'Beltrano_X', cmd: 'cadeia', tempo: 120, avisos: 0 })], alertaAceite: 'O motivo cita 678', mensagens: { topicoPrivado: true, topicoId: '999' } }), [], { gm: {} }, { 1039: 'Fulano_Tal' }],
  ['permanente e limites', base({ alvos: [alvo(A1, { tempo: 0, avisos: 2 }), alvo(A2, { contaId: '7', tempo: 200 }), alvo(A3, { contaId: '8', cmd: 'cadeia', tempo: 500 })] }), [], { gm: { permitirPermanente: false, maxBanDias: 90, maxAvisos: 3, modoTeste: false } }, {}],
  ['executando incerto', base({ status: 'executando', executor: 'gamemode', alvos: [alvo(A1)] }), [{ alvoId: A1, rodada: 1, status: 'incerto', codigo: 'TIMEOUT_GAMEMODE', tipo: 'ban', tempo: 3, avisos: 1, motivo: 'saav [DC]', nick: '', conta: 1039, aprovadoPor: 'joao', teste: false, confirmadoPor: [{ nome: 'maria' }] }], { gm: { modoTeste: false } }, {}],
  ['falhou recusada', base({ alvos: [alvo(A1), alvo(A2, { contaId: '55' })] }), [{ alvoId: A1, rodada: 1, status: 'recusada', codigo: 'CONTA_INEXISTENTE', tipo: 'ban', tempo: 3, avisos: 1, motivo: 'saav [DC]', conta: 1039, teste: false }, { alvoId: A2, rodada: 2, status: 'erro', codigo: 'ERRO_GAMEMODE', tipo: 'ban', tempo: 3, avisos: 1, motivo: 'saav [DC]', conta: 55, teste: false }], { gm: { modoTeste: false } }, {}],
  ['ja banido permanente', base({ alvos: [alvo(A1, { tempo: 0 })] }), [{ alvoId: A1, rodada: 1, status: 'recusada', codigo: 'JA_BANIDO', tipo: 'ban', tempo: 0, avisos: 0, motivo: 'x [DC]', conta: 1039, teste: true }], { gm: {} }, {}],
  ['aplicada com org e troca', base({ status: 'executando', executor: 'gamemode', alvos: [alvo(A1)] }), [{ alvoId: A1, rodada: 1, status: 'aplicada', codigo: 'OK', tipo: 'ban', tempo: 5, avisos: 1, motivo: 'saav [DC]', conta: 1039, troca: true, motivoAnterior: 'dm [DC]', resultado: { nome: 'Fulano_Tal', organizacao: 'Tropa da Holanda ( Membro - 4)', conta: 1039 }, aprovadoPor: 'ana', teste: false }], { gm: {} }, {}],
  ['sem jogo', base({ status: 'aplicada', aplicadaPor: { nomePc: 'manual:Carlos' }, alvos: [alvo(A1)] }), [], { gm: {} }, {}],
  ['cancelada', base({ status: 'cancelada', alvos: [alvo(A1, { removido: true }), alvo(A2, { contaId: '12', regra: '', motivo: 'xyz', sugestao: '' })] }), [], { gm: {} }, {}],
  ['sem org', base({ status: 'executando', executor: 'gamemode', alvos: [alvo(A1, { motivo: 'Ação ilegal / teste' })] }), [{ alvoId: A1, rodada: 1, status: 'aprovado', codigo: '', tipo: 'ban', tempo: 3, avisos: 1, motivo: 'Acao ilegal / teste [DC]', conta: 1039, resultado: { nome: 'Z_Z', organizacao: 'Civil' }, teste: false }], { gm: {} }, {}],
];
const saida = casos.map(([nome, p, pedidos, servidor, nicks]) => {
  const r = montar(p, pedidos, servidor, new Map(Object.entries(nicks).map(([k, v]) => [Number(k), v])));
  const emb = r.embeds.map(e => { const j = e.toJSON(); delete j.timestamp; return j; });
  return { nome, punicao: p, pedidos, servidor, nicks, embeds: emb, components: r.components.map(c => c.toJSON()) };
});
process.stdout.write(JSON.stringify(saida, null, 1), () => process.exit(0));
