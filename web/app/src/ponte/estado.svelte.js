// Ponte do estado: os módulos antigos importam ./estado.js e recebem este, com o mesmo
// objeto `estado` envolto em $state. Mudar um campo atualiza só o que depende dele.
import * as original from '../../../public/js/estado.js?original';

export * from '../../../public/js/estado.js?original';

export const estado = $state(original.estado);
