const raiz = process.argv[2];
const t = require(raiz + '/services/ponteSamp/trocaDeBan.js');
const PontePedidoGm = require(raiz + '/models/PontePedidoGm');
const juntar = [['RUSH [DC]','KOS + CL [DC]'],['', 'saav [DC]'],['saav [DC]','SAAV [DC]'],['dm + rush + kos [DC]','rush + cl [dc]'],
 ['Motivo bem grande numero um + outro motivo grande dois [DC]','Novo motivo comprido de verdade [DC]'],['a + b + c + d + e + f + g + h + i + j + k + l [DC]','motivo novo com quarenta letras aqui [DC]'],
 ['Ação [DC]','Ilegal [DC]'],['x','y']];
const D = 86400000, agora = 1800000000000;
const ativos = [
  [], [{tipo:'ban',tempo:3,motivo:'a [DC]',em:agora-D}], [{tipo:'ban',tempo:3,motivo:'a',em:agora-5*D}],
  [{tipo:'ban',tempo:3,motivo:'a',em:agora-2*D},{tipo:'ban',tempo:5,motivo:'b',em:agora-D}],
  [{tipo:'ban',tempo:0,motivo:'perm',em:agora-D}], [{tipo:'ban',tempo:0,motivo:'perm',em:agora-3*D},{tipo:'desbanir',tempo:0,motivo:'x',em:agora-2*D},{tipo:'ban',tempo:2,motivo:'',em:agora-D}],
  [{tipo:'ban',tempo:1,motivo:'c',em:agora-D+3600000}], [{tipo:'ban',tempo:1,motivo:'c',em:agora-D+60000}]
];
(async () => {
  const saida = { juntar: juntar.map(([a,n]) => ({ a, n, r: t.juntarMotivos(a, n) })), ativo: [] };
  for (const ev of ativos) {
    PontePedidoGm.find = () => ({ sort: () => ({ lean: async () => ev.map(e => ({ ...e, respondidoEm: new Date(e.em) })) }) });
    const r = await t.banAtivoDoBot({ guildId: '1', conta: 5, agora });
    saida.ativo.push({ eventos: ev, agora, r: r && { ...r, fim: undefined, restanteDias: r.permanente ? null : r.restanteDias } });
  }
  process.stdout.write(JSON.stringify(saida, null, 1), () => process.exit(0));
})();
