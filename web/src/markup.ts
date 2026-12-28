export type Mark = 'bold' | 'italic' | 'strike' | 'spoiler' | 'quote';
export type Node = string | { type: Mark; children: Node[] } | { type: 'code' | 'block' | 'link'; text: string };

const INLINE =
  /`([^`\n]+)`|\*\*(\S(?:.*?\S)?)\*\*|~~(\S(?:.*?\S)?)~~|\|\|(\S(?:.*?\S)?)\|\||\*([^\s*](?:[^*\n]*[^\s*])?)\*|(?<![\p{L}\p{N}_])_([^\s_](?:[^_\n]*[^\s_])?)_(?![\p{L}\p{N}_])|(https?:\/\/[^\s<>]+)/su;

/** Pontuação no fim da frase não faz parte do link; parêntese só faz se abriu dentro dele. */
function trimLink(link: string): string {
  for (;;) {
    const last = link.at(-1)!;
    const unopened = last === ')' && link.split(')').length > link.split('(').length;
    if (!/[.,;:!?'"*_~|\]]/.test(last) && !unopened) return link;
    link = link.slice(0, -1);
  }
}

function inline(text: string): Node[] {
  const nodes: Node[] = [];
  let rest = text;
  for (let match = INLINE.exec(rest); match; match = INLINE.exec(rest)) {
    if (match.index > 0) nodes.push(rest.slice(0, match.index));
    const [whole, code, bold, strike, spoiler, star, underscore, url] = match;
    let used = whole.length;
    if (code !== undefined) nodes.push({ type: 'code', text: code });
    else if (url !== undefined) {
      const link = trimLink(url);
      used = link.length;
      nodes.push(URL.canParse(link) ? { type: 'link', text: link } : link);
    } else {
      const type: Mark = bold !== undefined ? 'bold' : strike !== undefined ? 'strike' : spoiler !== undefined ? 'spoiler' : 'italic';
      nodes.push({ type, children: inline((bold ?? strike ?? spoiler ?? star ?? underscore)!) });
    }
    rest = rest.slice(match.index + used);
  }
  if (rest) nodes.push(rest);
  return nodes;
}

/** Transforma o texto da mensagem em nós; nada vira HTML, então o conteúdo nunca é executado. */
export function parse(text: string): Node[] {
  return text.split(/```(?:[\w+-]*\n)?([\s\S]+?)```/).flatMap((part, i): Node[] => {
    if (i % 2) return [{ type: 'block', text: part.replace(/\n$/, '') }];
    return part.split(/((?:^>[^\n]*(?:\n|$))+)/m).flatMap((piece): Node[] =>
      piece.startsWith('>')
        ? [{ type: 'quote', children: inline(piece.replace(/\n$/, '').replace(/^> ?/gm, '')) }]
        : inline(piece),
    );
  });
}

/** Texto sem formatação, para trechos citados. Spoilers continuam escondidos. */
export function plain(text: string): string {
  const flat = (node: Node): string => {
    if (typeof node === 'string') return node;
    if (node.type === 'spoiler') return '(spoiler)';
    const content = 'text' in node ? node.text : node.children.map(flat).join('');
    return node.type === 'quote' || node.type === 'block' ? ` ${content} ` : content;
  };
  return parse(text).map(flat).join('').replace(/\s+/g, ' ').trim();
}
