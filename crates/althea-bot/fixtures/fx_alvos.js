const raiz = process.argv[2];
const a = require(raiz + '/services/ponteSamp/aceite.js');
const v = require(raiz + '/services/ponteSamp/validacao.js');
const casos = [
 ['RUSH+Saav (1267697) + RUSH (1200445+1263958)', '1267697+1200445+1263958'],
 ['Dm 517416 / 520817 Kos', '517416+520817'],
 ['1921(saav rush)', '1921'], ['(1921 saav rush', '1921'], ['1921 saav rush', '1921'],
 ['1039 saav + rush + 1921 +saav', '1039+1921'],
 ['1001 saav e os demais DM', '1001+1002+1003'],
 ['VDM, Rush + Saav de ambos e Slide do 1267835', '1267835+1267836'],
 ['{2216309+2008579 rpftw} {2014105 saav+cs}', '2216309+2008579+2014105'],
 ['678 quebra de regra', '878+61'], ['saav 10 rush 20', '10+20'], ['10 saav 20 rush', '10+20'],
 ['DM 30 dias', '1234'], ['Saaav', '555'], ['rusch', '555'], ['money farn', '555'],
 ['mute já dado no jogo', '1234'], ['zaralho', 'Fulano_Tal+1234'], ['', '1234'],
 ['saav (1234) e o resto rush', '1234+999+888'], ['/rush {cor}\nlinha', '4321'],
 ['RDM 120 min', '7777'], ['Dm 517416 | 520817 Kos ; 999 cs', '517416+520817+999'],
];
const tabela = v.ITENS_TABELA;
const saida = casos.map(([motivo, acusadoId]) => {
  const acus = v.separarContas(acusadoId);
  return {
    motivo, acusadoId,
    porAcusado: Object.fromEntries(a.motivosPorAcusado(motivo, acus)),
    fora: a.contasForaDosAcusados(motivo, acus),
    alvos: a.montarAlvos({ acusadoId, motivoAceite: motivo }, tabela),
    limpo: v.limparMotivo(motivo), sufixo: v.motivoComSufixo(motivo),
    sugestao: v.sugerirMotivo(motivo)?.nome || null,
  };
});
process.stdout.write(JSON.stringify(saida, null, 1), () => process.exit(0));
