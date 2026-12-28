# Varanda, etapa 1 (base): plano de construção

> **Execução:** na própria sessão, tarefa por tarefa, com superpowers:executing-plans. Os passos usam caixas (`- [ ]`).

**Objetivo:** contas, servidores, canais, cargos, permissões e mensagens em tempo real, funcionando no navegador.

**Arquitetura:** um processo Node serve a API HTTP, o WebSocket e os arquivos da interface. Toda escrita passa pela API HTTP; o WebSocket só entrega eventos, filtrados pela permissão de cada pessoa. O SQLite guarda tudo.

**Tecnologias:** Node 26 (TypeScript nativo, `node:sqlite`, `node:test`), `ws`, React, Vite.

**Desenho:** [desenho-varanda.md](desenho-varanda.md)

## Regras gerais

- Nome, paleta, ícones, sons, textos e layout originais. Nenhum recurso visual ou marca do Discord.
- Layout: seletor de servidor no topo da coluna de canais, conversa no centro, membros à direita. No celular, uma coluna por vez.
- Interface em português do Brasil.
- Só entra quem tem convite; a primeira conta é a administradora.
- O servidor confere a permissão em toda leitura, escrita e evento. Sem acesso ao canal, a resposta é 404, para não revelar que ele existe.
- Senhas com `scrypt`; sessão em cookie `HttpOnly`, `SameSite=Strict`, e `Secure` quando houver HTTPS. O banco guarda só o hash do token.
- Escritas e conexão WebSocket com `Origin` de outro endereço são recusadas.
- TypeScript do servidor só com sintaxe que o Node remove sozinho: sem `enum` nem propriedades no construtor.
- Sem commits: a pasta não é um repositório e isso não foi pedido.

## Pontos de atenção

1. Pessoa perde acesso a um canal com o app aberto: para de receber eventos na hora (tarefa 5).
2. Conexão cai e volta: as mensagens perdidas aparecem, sem repetição (tarefa 7).
3. Dois cadastros usam ao mesmo tempo a última vaga de um convite: só um entra (tarefa 2).
4. Mensagem vazia, só com espaços ou acima de 4.000 caracteres: recusada, e o texto continua no campo (tarefas 4 e 7).
5. Quem gerencia cargos tenta dar a si mesmo um poder que não tem: recusado (tarefa 3).

## Arquivos

| Arquivo | Responsabilidade |
|---|---|
| `server/db.ts` | Abrir o banco, criar tabelas, transações |
| `server/auth.ts` | Senha, sessão, limite de tentativas |
| `server/permissions.ts` | Cálculo de permissões |
| `server/spaces.ts` | Servidores, canais, cargos, membros, convites |
| `server/messages.ts` | Mensagens, histórico, leitura |
| `server/realtime.ts` | Conexões, presença, entrega de eventos |
| `server/app.ts` | Rotas HTTP, validação, erros, arquivos da interface |
| `server/index.ts` | Ler configuração e ligar o servidor |
| `web/src/api.ts`, `web/src/live.ts` | Chamadas HTTP e conexão ao vivo com reconexão |
| `web/src/App.tsx`, `web/src/components/*` | Telas |
| `web/src/styles.css` | Cores, tipografia e layout |
| `test/*.test.ts` | Testes do servidor, com banco em memória |

## Tarefa 1: banco e servidor

**Produz:** `openDb(path: string): DatabaseSync`, `tx<T>(db, fn: () => T): T`, `createApp({ db, origin }): http.Server`

- [ ] Teste: `GET /api/health` responde `200 {"ok":true}`; rota desconhecida em `/api` responde 404 em JSON; corpo JSON inválido responde 400; corpo acima de 1 MB responde 413.
- [ ] Criar tabelas com chaves estrangeiras ligadas e modo WAL: `users`, `sessions`, `spaces`, `members`, `roles`, `member_roles`, `categories`, `channels`, `overrides`, `invites`, `messages`, `reads`. IDs são inteiros crescentes; datas são milissegundos.
- [ ] `npm test` passa.

## Tarefa 2: contas e convites

**Produz:** `register`, `login`, `userFromCookie(db, header): User | null`; rotas `POST /api/register`, `/api/login`, `/api/logout`, `GET /api/me`

- [ ] Teste: a primeira conta entra sem convite e tem `admin: 1`; a segunda sem convite recebe 403; convite vencido ou esgotado recebe 403.
- [ ] Teste: dois cadastros simultâneos no último uso do convite resultam em um 201 e um 403.
- [ ] Teste: usuário tem 3 a 24 caracteres entre `a-z`, `0-9`, `_` e `.`, sem diferenciar maiúsculas; senha tem no mínimo 8.
- [ ] Teste: senha errada e usuário inexistente dão a mesma resposta 401; a 11ª tentativa em 10 minutos dá 429.
- [ ] Teste: depois de sair, o cookie antigo recebe 401.

## Tarefa 3: servidores, canais, cargos e permissões

**Produz:** `can(db, userId, channelId, perm): boolean`, `canInSpace(db, userId, spaceId, perm): boolean`

Permissões: `VIEW`, `SEND`, `MANAGE_MESSAGES`, `MANAGE_CHANNELS`, `MANAGE_ROLES`, `INVITE`, `KICK`, `BAN`, `TIMEOUT`, `CONNECT`, `SPEAK`, `ADMIN`.

Ordem do cálculo: dono pode tudo; soma dos cargos; `ADMIN` pode tudo; exceções do canal para todos, depois para os cargos, depois para a pessoa. Em cada nível, negar é aplicado antes de permitir. Sem `VIEW`, nada mais vale.

- [ ] Teste do cálculo com um caso para cada nível acima.
- [ ] Teste: canal privado não aparece em `GET /api/spaces/:id` para quem não tem acesso.
- [ ] Teste: quem tem `MANAGE_ROLES` sem `BAN` recebe 403 ao criar cargo com `BAN`, e 403 ao alterar cargo igual ou acima do seu.
- [ ] Teste: criar servidor gera os canais `geral` (texto) e `Sala` (voz); o dono não pode sair sem transferir ou apagar.
- [ ] Rotas de criar, alterar e apagar para servidores, categorias, canais, cargos, exceções e convites.

## Tarefa 4: mensagens

**Produz:** `GET /api/channels/:id/messages?before=&after=&limit=`, `POST /api/channels/:id/messages`, `PATCH` e `DELETE /api/messages/:id`, `POST /api/channels/:id/read`

- [ ] Teste: envio aceita de 1 a 4.000 caracteres depois de tirar os espaços das pontas; fora disso dá 400.
- [ ] Teste: `before` e `after` paginam 50 por vez, sem repetir nem pular.
- [ ] Teste: só o autor edita; o autor ou quem tem `MANAGE_MESSAGES` apaga.
- [ ] Teste: repetir o envio com o mesmo `nonce` devolve a mensagem original.
- [ ] Teste: canal de avisos aceita envio só de quem tem `MANAGE_MESSAGES`.

## Tarefa 5: tempo real

**Produz:** `/ws` e `publish(event, { channelId } | { spaceId } | { userId })`. Eventos: `message.created`, `message.updated`, `message.deleted`, `typing`, `presence`, `space.changed`.

- [ ] Teste: dois membros conectados recebem `message.created`; quem não vê o canal não recebe.
- [ ] Teste: ao retirar o `VIEW` de alguém conectado, a mensagem seguinte não chega a essa pessoa.
- [ ] Teste: conexão sem sessão ou com outro `Origin` é recusada; sair da conta fecha as conexões dela.
- [ ] Teste: com duas abas, fechar uma mantém a pessoa online.

## Tarefa 6: visual e estrutura da interface

- [ ] Usar as skills `ui-ux-pro-max`, `frontend-design` e `impeccable` para definir a identidade do Varanda antes de escrever as telas.
- [ ] Construir entrada, cadastro por convite, seletor de servidor, canais, conversa, membros e configurações de servidor, cargos e canal.
- [ ] Rótulos visíveis, foco por teclado, contraste AA e respeito a movimento reduzido.

## Tarefa 7: conversa ao vivo na interface

**Consome:** rotas da tarefa 4 e eventos da tarefa 5.

- [ ] Envio com Enter, nova linha com Shift+Enter, editar, apagar, digitando, presença e não lidas.
- [ ] Ao falhar, a mensagem fica marcada com a ação "Tentar de novo" e mantém o texto.
- [ ] Ao reconectar, buscar com `after` a partir da última mensagem e juntar por ID.
- [ ] Rolar para cima carrega o histórico sem pular de posição; mensagem nova não puxa a tela de quem está lendo o histórico.

## Tarefa 8: verificação

- [ ] `npm test` e `npm run build` sem erros.
- [ ] No navegador, com duas contas: cadastro, convite, conversa, canal privado, queda de conexão, tamanhos 375 e 1280.
- [ ] Rodar `unslop-ui` nos arquivos da interface.

## Próximos planos

Mensagens completas; amigos e conversas diretas; voz, vídeo e tela com LiveKit; moderação, notificações e bots; revisão final. Cada um é escrito quando a etapa anterior estiver funcionando.
