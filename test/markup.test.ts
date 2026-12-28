import assert from 'node:assert/strict';
import { test } from 'node:test';
import { parse, plain } from '../web/src/markup.ts';

test('formata o texto da mensagem', () => {
  assert.deepEqual(parse('oi **forte *e* leve** fim'), [
    'oi ', { type: 'bold', children: ['forte ', { type: 'italic', children: ['e'] }, ' leve'] }, ' fim',
  ]);
  assert.deepEqual(parse('~~a~~||b||`**c**`'), [
    { type: 'strike', children: ['a'] }, { type: 'spoiler', children: ['b'] }, { type: 'code', text: '**c**' },
  ]);
  assert.deepEqual(parse('antes\n> um\n> dois\ndepois'), ['antes\n', { type: 'quote', children: ['um\ndois'] }, 'depois']);
  assert.deepEqual(parse('```js\na < b\n```'), [{ type: 'block', text: 'a < b' }]);
});

test('não formata o que é texto comum', () => {
  for (const plain of ['2 * 3 * 4', 'nome_de_arquivo_x', '** a **', '<b>x</b>', 'javascript:alert(1)', '**', '```']) {
    assert.deepEqual(parse(plain), [plain]);
  }
});

test('separa a pontuação dos links', () => {
  assert.deepEqual(parse('(veja https://a.com/b_c_d).'), ['(veja ', { type: 'link', text: 'https://a.com/b_c_d' }, ').']);
  assert.deepEqual(parse('https://a.com/x_(y)'), [{ type: 'link', text: 'https://a.com/x_(y)' }]);
  assert.equal(parse('http://...').some((node) => typeof node !== 'string'), false);
});

test('texto longo e repetitivo não trava', () => {
  const started = performance.now();
  for (const piece of ['*', '**a', '||', '`', '> ', '_a', 'https://']) parse(piece.repeat(4000).slice(0, 4000));
  assert.ok(performance.now() - started < 1000);
});

test('trecho citado sai sem símbolos e sem revelar spoiler', () => {
  assert.equal(plain('**Oi** _você_\n> citação\n||segredo|| `x`'), 'Oi você citação (spoiler) x');
});
