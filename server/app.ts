import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import type { DatabaseSync } from 'node:sqlite';
import {
  changePassword, createLogin, createReset, endSession, register, resetPassword, sessionKey, startSession, updateProfile, userFrom, type User,
} from './auth.ts';
import { HttpError } from './errors.ts';
import { saveFile, sendFile, sweepFiles } from './files.ts';
import { addEmoji, deleteEmoji, readAll, sendImage, setAvatar, setIcon } from './images.ts';
import * as manage from './manage.ts';
import {
  deleteMessage, editMessage, insertMessage, listMessages, listPinned, markRead, requireMessage, requireSend, searchMessages, sendMessage, setPinned,
  setReaction, threadRoot, vote, type Message,
} from './messages.ts';
import {
  acceptFriend, addToGroup, leaveGroup, listDirect, listPeople, openDirect, removeFriend, renameGroup, requestFriend, setBlocked,
} from './people.ts';
import { pushKey, pushMessage, setAlert, subscribe, unsubscribe } from './alerts.ts';
import { listAudit } from './audit.ts';
import * as moderation from './moderation.ts';
import { P } from './permissions.ts';
import { evict, joinCall, type VoiceConfig } from './voice.ts';
import { createHub } from './realtime.ts';
import { serveStatic } from './static.ts';
import { acceptInvite, createInvite, createSpace, getSpace, listSpaces } from './spaces.ts';

const MAX_BODY = 1024 * 1024;

/** O resto (conta, amigos, convites, configuração do servidor) é só para pessoas. */
const BOT_ROUTES = new Set([
  'GET /api/me', 'GET /api/spaces', 'GET /api/spaces/:id', 'GET /api/spaces/:id/search', 'GET /api/images/:key', 'GET /api/files/:key',
  'GET /api/channels/:id/messages', 'POST /api/channels/:id/messages', 'POST /api/channels/:id/files', 'POST /api/channels/:id/typing', 'POST /api/channels/:id/read', 'GET /api/channels/:id/pins',
  'GET /api/messages/:id', 'PATCH /api/messages/:id', 'DELETE /api/messages/:id', 'PUT /api/messages/:id/reactions', 'DELETE /api/messages/:id/reactions', 'PUT /api/messages/:id/vote', 'PUT /api/messages/:id/pin', 'DELETE /api/messages/:id/pin',
  'DELETE /api/spaces/:id/members/:id', 'PUT /api/spaces/:id/bans/:id', 'PUT /api/spaces/:id/mutes/:id',
]);
const HOOKS_PER_MINUTE = 30;

type Body = Record<string, unknown>;
/** `sent`: a rota já respondeu por conta própria, como no envio de arquivos. */
type Reply = { status?: number; body: unknown; cookie?: string; sent?: boolean };
type Context = { req: IncomingMessage; res: ServerResponse; params: string[]; body: Body; query: URLSearchParams; id: number; ids: number[] };
type Handler = (ctx: Context) => Reply | Promise<Reply>;
type UserHandler = (ctx: Context & { user: User }) => Reply | Promise<Reply>;

async function readBody(req: IncomingMessage): Promise<Body> {
  const data = await readAll(req, MAX_BODY, 'O conteúdo enviado é grande demais.');
  if (data.length === 0) return {};
  let parsed: unknown;
  try {
    parsed = JSON.parse(data.toString('utf8'));
  } catch {
    throw new HttpError(400, 'O conteúdo enviado não é um JSON válido.');
  }
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
    throw new HttpError(400, 'O conteúdo enviado precisa ser um objeto JSON.');
  }
  return parsed as Body;
}

type Options = { db: DatabaseSync; origin: string; filesDir: string; dist?: string; voice?: VoiceConfig | null };
export function createApp({ db, origin, filesDir, dist = 'dist', voice = null }: Options): Server & { shutdown: () => void } {
  const server = createServer(onRequest);
  const hub = createHub(db, server, origin, (channelId, userId) => {
    if (voice) evict(voice, channelId, userId).catch((error) => console.error(error));
  });
  const secure = origin.startsWith('https:');
  const login = createLogin(db);
  const routes: { method: string; pattern: RegExp; handler: Handler; raw: boolean }[] = [];
  const sweep = () => void sweepFiles(db, filesDir).catch((error) => console.error(error));
  sweep();
  const sweeper = setInterval(sweep, 60 * 60 * 1000);
  sweeper.unref();
  server.on('close', () => clearInterval(sweeper));

  const open = (method: string, path: string, handler: Handler, raw = false) => {
    const pattern = path.replaceAll(':id', '(\\d{1,15})').replaceAll(':key', '([\\w-]{1,64})');
    routes.push({ method, pattern: new RegExp(`^${pattern}$`), handler, raw });
  };
  const signedIn = (method: string, path: string, handler: UserHandler, raw = false) =>
    open(method, path, (ctx) => {
      const user = userFrom(db, ctx.req.headers);
      if (!user) throw new HttpError(401, 'Entre na sua conta para continuar.');
      if (user.bot && !BOT_ROUTES.has(`${method} ${path}`)) throw new HttpError(403, 'Robôs não podem usar esta função.');
      return handler({ ...ctx, user });
    }, raw);

  const done: Reply = { body: { ok: true } };
  const changed = (spaceId: number): Reply => {
    hub.publish({ type: 'space.changed', spaceId }, { spaceId });
    return done;
  };

  open('GET', '/api/health', () => done);
  open('POST', '/api/register', async ({ body }) => {
    const user = await register(db, body);
    for (const space of listSpaces(db, user.id)) changed(space.id);
    return { status: 201, body: { user }, cookie: startSession(db, user.id, secure) };
  });
  open('POST', '/api/login', async ({ req, body }) => {
    const user = await login(body, req.socket.remoteAddress ?? '');
    return { body: { user }, cookie: startSession(db, user.id, secure) };
  });
  open('POST', '/api/logout', ({ req }) => {
    const cookie = endSession(db, req.headers.cookie, secure);
    hub.dropEnded();
    return { ...done, cookie };
  });
  open('POST', '/api/reset', async ({ body }) => {
    const userId = await resetPassword(db, body);
    hub.dropEnded();
    return { ...done, cookie: startSession(db, userId, secure) };
  });
  signedIn('POST', '/api/users/:id/reset', ({ user, id }) => ({ status: 201, body: createReset(db, user, id) }));
  signedIn('GET', '/api/me', ({ user }) => ({ body: { user } }));
  const profileChanged = (userId: number): Reply => {
    hub.publish({ type: 'profile.changed', userId }, { userIds: hub.contacts(userId) });
    return done;
  };
  signedIn('PATCH', '/api/me', ({ user, body }) => {
    const next = updateProfile(db, user, body);
    if (next.mode !== user.mode) hub.announce(user.id);
    profileChanged(user.id);
    return { body: { user: next } };
  });
  signedIn('PUT', '/api/me/avatar', async ({ user, req }) => {
    await setAvatar(db, user.id, req);
    return profileChanged(user.id);
  }, true);
  signedIn('DELETE', '/api/me/avatar', async ({ user }) => {
    await setAvatar(db, user.id, null);
    return profileChanged(user.id);
  });
  signedIn('POST', '/api/me/password', async ({ user, req, body }) => {
    await changePassword(db, user, req.headers.cookie, body);
    hub.dropEnded();
    return done;
  });
  signedIn('GET', '/api/images/:key', ({ params, res }) => {
    sendImage(db, params[0], res);
    return { body: null, sent: true };
  });
  signedIn('GET', '/api/spaces', ({ user }) => ({ body: { spaces: listSpaces(db, user.id) } }));
  signedIn('POST', '/api/spaces', ({ user, body }) => ({ status: 201, body: { space: createSpace(db, user.id, body) } }));
  signedIn('GET', '/api/spaces/:id', ({ user, id }) => ({ body: getSpace(db, user.id, id) }));
  signedIn('POST', '/api/spaces/:id/invites', ({ user, id, body }) => ({
    status: 201,
    body: createInvite(db, user.id, id, body),
  }));
  signedIn('POST', '/api/invites/accept', ({ user, body }) => {
    const spaceId = acceptInvite(db, user.id, body);
    changed(spaceId);
    return { body: { spaceId } };
  });
  signedIn('PATCH', '/api/spaces/:id', ({ user, id, body }) => {
    manage.renameSpace(db, user.id, id, body);
    return changed(id);
  });
  signedIn('PUT', '/api/spaces/:id/icon', async ({ user, id, req }) => {
    await setIcon(db, user.id, id, req);
    return changed(id);
  }, true);
  signedIn('DELETE', '/api/spaces/:id/icon', async ({ user, id }) => {
    await setIcon(db, user.id, id, null);
    return changed(id);
  });
  signedIn('POST', '/api/spaces/:id/emojis', async ({ user, id, query, req }) => {
    await addEmoji(db, user.id, id, query, req);
    return changed(id);
  }, true);
  signedIn('DELETE', '/api/emojis/:id', ({ user, id }) => changed(deleteEmoji(db, user.id, id)));
  signedIn('DELETE', '/api/spaces/:id', ({ user, id }) => {
    const userIds = hub.membersOf(id);
    manage.deleteSpace(db, user.id, id);
    hub.publish({ type: 'space.changed', spaceId: id }, { userIds });
    return done;
  });
  signedIn('POST', '/api/spaces/:id/transfer', ({ user, id, body }) => {
    manage.transferSpace(db, user.id, id, body);
    return changed(id);
  });
  signedIn('POST', '/api/spaces/:id/leave', ({ user, id }) => {
    const userIds = hub.membersOf(id);
    manage.leaveSpace(db, user.id, id);
    hub.publish({ type: 'space.changed', spaceId: id }, { userIds });
    return done;
  });

  const peopleChanged = (a: number, b: number): Reply => {
    hub.publish({ type: 'people.changed' }, { userIds: [a, b] });
    return done;
  };
  signedIn('GET', '/api/people', ({ user }) => ({ body: listPeople(db, user.id) }));
  signedIn('POST', '/api/friends', ({ user, body }) => {
    const other = requestFriend(db, user.id, body);
    if (listPeople(db, user.id).friends.some((friend) => friend.id === other)) hub.introduce(user.id, other);
    return peopleChanged(user.id, other);
  });
  signedIn('PUT', '/api/friends/:id', ({ user, id }) => {
    acceptFriend(db, user.id, id);
    hub.introduce(user.id, id);
    return peopleChanged(user.id, id);
  });
  signedIn('DELETE', '/api/friends/:id', ({ user, id }) => {
    removeFriend(db, user.id, id);
    return peopleChanged(user.id, id);
  });
  signedIn('PUT', '/api/blocks/:id', ({ user, id }) => {
    setBlocked(db, user.id, id, true);
    return peopleChanged(user.id, id);
  });
  signedIn('DELETE', '/api/blocks/:id', ({ user, id }) => {
    setBlocked(db, user.id, id, false);
    return peopleChanged(user.id, id);
  });

  const directChanged = (id: number, userIds = hub.membersOf(id)): Reply => {
    hub.publish({ type: 'direct.changed', spaceId: id }, { userIds });
    return { body: { id } };
  };
  signedIn('GET', '/api/direct', ({ user }) => ({ body: { direct: listDirect(db, user.id) } }));
  signedIn('POST', '/api/direct', ({ user, body }) => directChanged(openDirect(db, user.id, body)));
  signedIn('PATCH', '/api/direct/:id', ({ user, id, body }) => {
    renameGroup(db, user.id, id, body);
    return directChanged(id);
  });
  signedIn('PUT', '/api/direct/:id/members/:id', ({ user, ids }) => {
    addToGroup(db, user.id, ids[0], ids[1]);
    return directChanged(ids[0]);
  });
  signedIn('POST', '/api/direct/:id/leave', ({ user, id }) => {
    const before = hub.membersOf(id);
    leaveGroup(db, user.id, id);
    return directChanged(id, before);
  });

  signedIn('POST', '/api/spaces/:id/categories', ({ user, id, body }) => {
    const category = manage.createCategory(db, user.id, id, body);
    changed(id);
    return { status: 201, body: { category } };
  });
  signedIn('PATCH', '/api/categories/:id', ({ user, id, body }) => changed(manage.updateCategory(db, user.id, id, body)));
  signedIn('DELETE', '/api/categories/:id', ({ user, id }) => changed(manage.deleteCategory(db, user.id, id)));

  signedIn('POST', '/api/spaces/:id/channels', ({ user, id, body }) => {
    const channel = manage.createChannel(db, user.id, id, body);
    changed(id);
    return { status: 201, body: { channel } };
  });
  signedIn('PATCH', '/api/channels/:id', ({ user, id, body }) => changed(manage.updateChannel(db, user.id, id, body)));
  signedIn('DELETE', '/api/channels/:id', ({ user, id }) => changed(manage.deleteChannel(db, user.id, id)));
  signedIn('GET', '/api/channels/:id/overrides', ({ user, id }) => ({
    body: { overrides: manage.listOverrides(db, user.id, id) },
  }));
  signedIn('PUT', '/api/channels/:id/overrides', ({ user, id, body }) => changed(manage.setOverride(db, user.id, id, body)));

  signedIn('POST', '/api/spaces/:id/roles', ({ user, id, body }) => {
    const role = manage.createRole(db, user.id, id, body);
    changed(id);
    return { status: 201, body: { role } };
  });
  signedIn('PATCH', '/api/roles/:id', ({ user, id, body }) => changed(manage.updateRole(db, user.id, id, body)));
  signedIn('DELETE', '/api/roles/:id', ({ user, id }) => changed(manage.deleteRole(db, user.id, id)));
  signedIn('PUT', '/api/roles/:id/members/:id', ({ user, ids }) =>
    changed(manage.setMemberRole(db, user.id, ids[0], ids[1], true)),
  );
  signedIn('DELETE', '/api/roles/:id/members/:id', ({ user, ids }) =>
    changed(manage.setMemberRole(db, user.id, ids[0], ids[1], false)),
  );

  signedIn('GET', '/api/channels/:id/messages', ({ user, id, query }) => ({ body: listMessages(db, user.id, id, query) }));
  const threadChanged = (message: Message) => {
    const root = threadRoot(db, message);
    if (root) hub.publish({ type: 'message.updated', message: root }, { channelId: root.channel_id });
  };
  const sent = ({ message, created }: { message: Message; created: boolean }): Reply => {
    if (created) {
      hub.publish({ type: 'message.created', message }, { channelId: message.channel_id });
      threadChanged(message);
      pushMessage(db, origin, message).catch((error) => console.error(error));
    }
    return { status: created ? 201 : 200, body: { message } };
  };
  signedIn('POST', '/api/channels/:id/messages', ({ user, id, body }) => sent(sendMessage(db, user.id, id, body)));

  const hookUse = new Map<number, { count: number; until: number }>();
  open('POST', '/api/webhooks/:key', ({ params, body }) => {
    const hook = moderation.webhookFor(db, params[0]);
    const now = Date.now();
    const use = hookUse.get(hook.user_id);
    const current = use && use.until > now ? use : { count: 0, until: now + 60_000 };
    if (++current.count > HOOKS_PER_MINUTE) throw new HttpError(429, `Um webhook publica até ${HOOKS_PER_MINUTE} mensagens por minuto.`);
    hookUse.set(hook.user_id, current);
    return sent(insertMessage(db, hook.user_id, hook.channel_id, { body: body.body }));
  });

  // Moderação
  const removed = (id: number, action: () => void): Reply => {
    const userIds = hub.membersOf(id);
    action();
    hub.dropEnded();
    hub.publish({ type: 'space.changed', spaceId: id }, { userIds });
    return done;
  };
  signedIn('DELETE', '/api/spaces/:id/members/:id', ({ user, ids: [id, target] }) => removed(id, () => moderation.kick(db, user.id, id, target)));
  signedIn('PUT', '/api/spaces/:id/bans/:id', ({ user, ids: [id, target], body }) => removed(id, () => moderation.ban(db, user.id, id, target, body)));
  signedIn('DELETE', '/api/spaces/:id/bans/:id', ({ user, ids: [id, target] }) => removed(id, () => moderation.unban(db, user.id, id, target)));
  signedIn('GET', '/api/spaces/:id/bans', ({ user, id }) => ({ body: { bans: moderation.listBans(db, user.id, id) } }));
  signedIn('PUT', '/api/spaces/:id/mutes/:id', ({ user, ids: [id, target], body }) => {
    moderation.mute(db, user.id, id, target, body);
    return changed(id);
  });
  signedIn('GET', '/api/spaces/:id/audit', ({ user, id, query }) => {
    manage.requirePerm(db, user.id, id, P.ADMIN);
    return { body: { entries: listAudit(db, id, Number(query.get('before')) || Number.MAX_SAFE_INTEGER) } };
  });
  signedIn('GET', '/api/spaces/:id/invites', ({ user, id }) => ({ body: { invites: moderation.listInvites(db, user.id, id) } }));
  signedIn('DELETE', '/api/invites/:key', ({ user, params }) => {
    moderation.deleteInvite(db, user.id, params[0]);
    return done;
  });
  signedIn('GET', '/api/spaces/:id/bots', ({ user, id }) => ({ body: { bots: moderation.listBots(db, user.id, id) } }));
  signedIn('POST', '/api/spaces/:id/bots', ({ user, id, body }) => {
    const bot = moderation.createBot(db, user.id, id, body);
    changed(id);
    return { status: 201, body: bot };
  });
  signedIn('DELETE', '/api/spaces/:id/bots/:id', ({ user, ids: [id, bot] }) => removed(id, () => moderation.deleteBot(db, user.id, id, bot)));

  // Avisos
  signedIn('PUT', '/api/alerts', ({ user, body }) => {
    setAlert(db, user.id, body);
    return done;
  });
  signedIn('GET', '/api/push', () => ({ body: { key: pushKey(db) } }));
  signedIn('POST', '/api/push', ({ user, body, req }) => {
    subscribe(db, user.id, sessionKey(req.headers.cookie)!, body);
    return done;
  });
  signedIn('DELETE', '/api/push', ({ user, body }) => {
    unsubscribe(db, user.id, body);
    return done;
  });
  signedIn('GET', '/api/messages/:id', ({ user, id }) => ({ body: { message: requireMessage(db, user.id, id) } }));
  signedIn('PATCH', '/api/messages/:id', ({ user, id, body }) => {
    const message = editMessage(db, user.id, id, body);
    hub.publish({ type: 'message.updated', message }, { channelId: message.channel_id });
    return { body: { message } };
  });
  signedIn('DELETE', '/api/messages/:id', ({ user, id }) => {
    const message = deleteMessage(db, user.id, id);
    const channelId = message.channel_id;
    hub.publish({ type: 'message.deleted', id, channelId }, { channelId });
    threadChanged(message);
    return done;
  });
  const updated = (message: Message): Reply => {
    hub.publish({ type: 'message.updated', message }, { channelId: message.channel_id });
    return { body: { message } };
  };
  signedIn('PUT', '/api/messages/:id/reactions', ({ user, id, body }) => updated(setReaction(db, user.id, id, body, true)));
  signedIn('DELETE', '/api/messages/:id/reactions', ({ user, id, body }) => updated(setReaction(db, user.id, id, body, false)));
  signedIn('PUT', '/api/messages/:id/vote', ({ user, id, body }) => updated(vote(db, user.id, id, body)));
  signedIn('PUT', '/api/messages/:id/pin', ({ user, id }) => updated(setPinned(db, user.id, id, true)));
  signedIn('DELETE', '/api/messages/:id/pin', ({ user, id }) => updated(setPinned(db, user.id, id, false)));
  signedIn('GET', '/api/channels/:id/pins', ({ user, id }) => ({ body: { messages: listPinned(db, user.id, id) } }));
  signedIn('GET', '/api/spaces/:id/search', ({ user, id, query }) => ({ body: searchMessages(db, user.id, id, query) }));
  signedIn('POST', '/api/channels/:id/files', async ({ user, id, req, query }) => ({
    status: 201,
    body: { file: await saveFile(db, filesDir, user.id, id, req, query) },
  }), true);
  signedIn('GET', '/api/files/:key', async ({ user, params, req, res }) => {
    await sendFile(db, filesDir, user.id, params[0], req, res);
    return { body: null, sent: true };
  });
  signedIn('POST', '/api/channels/:id/read', ({ user, id, body }) => {
    return { body: markRead(db, user.id, id, body) };
  });
  signedIn('POST', '/api/channels/:id/call', ({ user, id }) => ({ body: joinCall(db, voice, user, id) }));
  signedIn('POST', '/api/channels/:id/typing', ({ user, id }) => {
    requireSend(db, user.id, id);
    hub.publish({ type: 'typing', channelId: id, userId: user.id, name: user.display_name }, { channelId: id });
    return done;
  });

  async function handle(req: IncomingMessage, res: ServerResponse): Promise<Reply> {
    const [path, search] = (req.url ?? '/').split('?', 2);
    const writes = req.method !== 'GET' && req.method !== 'HEAD';
    if (writes && req.headers.origin && req.headers.origin !== origin) {
      throw new HttpError(403, 'Pedido recusado: veio de outro endereço.');
    }
    for (const route of routes) {
      const match = route.method === req.method && route.pattern.exec(path);
      if (!match) continue;
      const params = match.slice(1);
      const ids = params.map(Number);
      const body = writes && !route.raw ? await readBody(req) : {};
      const reply = await route.handler({ req, res, params, body, query: new URLSearchParams(search), id: ids[0], ids });
      if (writes) hub.recheckCalls();
      return reply;
    }
    throw new HttpError(404, 'Não encontrado.');
  }

  async function onRequest(req: IncomingMessage, res: ServerResponse) {
    if (!req.url?.startsWith('/api/')) return serveStatic(req, res, dist, voice ? [voice.url, voice.url.replace(/^ws/, 'http')] : []);
    let reply: Reply;
    try {
      reply = await handle(req, res);
      if (reply.sent) return;
    } catch (error) {
      if (res.headersSent || (req.destroyed && !req.complete)) return void res.destroy();
      const known = error instanceof HttpError;
      if (!known) console.error(error);
      reply = {
        status: known ? error.status : 500,
        body: { error: known ? error.message : 'Algo deu errado no servidor. Tente de novo.' },
      };
    }
    res.writeHead(reply.status ?? 200, {
      'Content-Type': 'application/json; charset=utf-8',
      'Cache-Control': 'no-store',
      'X-Content-Type-Options': 'nosniff',
      ...(reply.cookie && { 'Set-Cookie': reply.cookie }),
    });
    res.end(JSON.stringify(reply.body));
    // Erro antes de ler um envio grande: descarta o resto para a conexão não travar.
    if (!req.complete) req.resume();
  }

  return Object.assign(server, { shutdown: hub.shutdown });
}
