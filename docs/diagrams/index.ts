import { architecture } from './architecture';
import { flows } from './flows';
import { tasks } from './tasks';

export { escape, renderFigure } from './drawing';
export const diagrams = new Map([...architecture, ...flows, ...tasks].map(fig => [fig.id, fig]));
