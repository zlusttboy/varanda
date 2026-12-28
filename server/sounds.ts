/** Sons do painel. A interface gera cada um na hora; o servidor só confere o nome. */
export const SOUNDS = ['sino', 'tambor', 'cuica', 'palmas', 'grilo', 'corneta', 'vitoria', 'queda'] as const;
export type Sound = (typeof SOUNDS)[number];
