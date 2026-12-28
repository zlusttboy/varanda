/** Acha `@nome` no texto. Usado no servidor (quem avisar) e na interface (o que destacar), para os dois concordarem. */
export function mentionPattern(names: string[]): RegExp {
  const options = [...names, EVERYONE].sort((a, b) => b.length - a.length).map((name) => name.replace(/[\\^$.*+?()[\]{}|/-]/g, '\\$&'));
  return new RegExp(`(?<![\\p{L}\\p{N}_])@(${options.join('|')})(?![\\p{L}\\p{N}_])`, 'giu');
}
export const EVERYONE = 'todos';
export const withoutCode = (body: string) => body.replace(/```[\s\S]*?```|`[^`\n]*`/g, ' ');
