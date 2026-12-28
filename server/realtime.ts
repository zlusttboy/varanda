import type { Server } from 'node:http';
import type { DatabaseSync } from 'node:sqlite';
import { WebSocket, WebSocketServer } from 'ws';
import { userFrom, type Credentials, type Mode } from './auth.ts';
import { can, P } from './permissions.ts';
import { SOUNDS } from './sounds.ts';
import { mayCall } from './voice.ts';

type Target = { channelId: number } | { spaceId: number } | { userIds: number[] };
export type VoiceState = { channelId: number; muted: boolean; deafened: boolean; camera: boolean; screen: boolean };
type Client = { userId: number; credentials: Credentials; alive: boolean; voice: VoiceState | null; speak: boolean; soundAt: number };
export type Hub = ReturnType<typeof createHub>;

const HEARTBEAT_MS = 30_000;
const SOUND_MS = 1000;
const MAX_BUFFER = 1024 * 1024;

/** `onLostCall` tira da chamada quem perdeu o acesso a ela. */
export function createHub(db: DatabaseSync, server: Server, origin: string, onLostCall: (channelId: number, userId: number) => void) {
  const wss = new WebSocketServer({ noServer: true, maxPayload: 1024 });
  const clients = new Map<WebSocket, Client>();

  const online = () => new Set([...clients.values()].map((client) => client.userId));

  /** Só quem está conectado e não escolheu ficar invisível. */
  function presence(userIds: number[]): Record<number, Mode> {
    const connected = online();
    const rows = db.prepare('SELECT id, mode FROM users WHERE id IN (SELECT value FROM json_each(?))')
      .all(JSON.stringify(userIds.filter((id) => connected.has(id)))) as { id: number; mode: Mode }[];
    return Object.fromEntries(rows.filter((row) => row.mode !== 'invisible').map((row) => [row.id, row.mode]));
  }
  function announce(userId: number, to = contacts(userId)) {
    publish({ type: 'presence', userId, mode: presence([userId])[userId] ?? null }, { userIds: to });
  }

  function send(ws: WebSocket, event: object) {
    if (ws.readyState !== WebSocket.OPEN) return;
    // Conexão travada: derruba, e a interface busca o que faltou ao voltar.
    if (ws.bufferedAmount > MAX_BUFFER) return ws.terminate();
    ws.send(JSON.stringify(event));
  }

  const membersOf = (spaceId: number) =>
    (db.prepare('SELECT user_id FROM members WHERE space_id = ?').all(spaceId) as { user_id: number }[]).map(
      (row) => row.user_id,
    );

  /** Amigos e pessoas que dividem servidor ou conversa com `userId`, incluindo ela mesma. */
  function contacts(userId: number): number[] {
    const rows = db
      .prepare(
        `SELECT b.user_id FROM members a JOIN members b ON b.space_id = a.space_id WHERE a.user_id = ?1
         UNION SELECT CASE WHEN low_id = ?1 THEN high_id ELSE low_id END FROM friendships WHERE accepted = 1 AND ?1 IN (low_id, high_id)`,
      )
      .all(userId) as { user_id: number }[];
    return [userId, ...rows.map((row) => row.user_id)];
  }

  /** A permissão é conferida a cada evento, então perder acesso vale na hora. */
  function publish(event: { type: string; [key: string]: unknown }, target: Target) {
    let receivers: Set<number>;
    if ('channelId' in target) {
      receivers = new Set([...online()].filter((userId) => can(db, userId, target.channelId, P.VIEW)));
    } else {
      receivers = new Set('spaceId' in target ? membersOf(target.spaceId) : target.userIds);
    }
    for (const [ws, client] of clients) if (receivers.has(client.userId)) send(ws, event);
  }

  /** Derruba as conexões cuja sessão deixou de valer. */
  function dropEnded() {
    for (const [ws, client] of clients) if (!userFrom(db, client.credentials)) ws.close(4001, 'Sessão encerrada');
  }

  /** Cada pessoa está em uma chamada por vez, na última conexão que avisou. */
  function setVoice(ws: WebSocket, client: Client, next: VoiceState | null) {
    const { userId } = client;
    const tell = (state: VoiceState | null, channelId: number) => publish({ type: 'voice', userId, state }, { channelId });
    for (const [other, otherClient] of clients) {
      if (!otherClient.voice || otherClient.userId !== userId || (other !== ws && !next)) continue;
      const left = otherClient.voice.channelId;
      otherClient.voice = null;
      if (left !== next?.channelId) tell(null, left);
    }
    client.voice = next;
    if (!next) return;
    client.speak = can(db, userId, next.channelId, P.SPEAK);
    tell(next, next.channelId);
  }

  function onMessage(ws: WebSocket, client: Client, data: string) {
    let message: { type?: unknown; state?: Partial<VoiceState> | null; sound?: unknown };
    try {
      message = JSON.parse(data) ?? {};
    } catch {
      return;
    }
    if (message.type === 'voice') {
      const { state } = message;
      if (!state) return setVoice(ws, client, null);
      if (!Number.isSafeInteger(state.channelId) || !mayCall(db, client.userId, state.channelId!)) return;
      const on = (value: unknown) => value === true;
      setVoice(ws, client, {
        channelId: state.channelId!, muted: on(state.muted), deafened: on(state.deafened), camera: on(state.camera), screen: on(state.screen),
      });
    }
    if (message.type === 'sound' && client.voice && client.speak && SOUNDS.some((sound) => sound === message.sound) && Date.now() - client.soundAt >= SOUND_MS) {
      client.soundAt = Date.now();
      const { channelId } = client.voice;
      for (const [to, other] of clients) if (other.voice?.channelId === channelId) send(to, { type: 'sound', userId: client.userId, sound: message.sound });
    }
  }

  /** Depois de mudar permissão, cargo, bloqueio ou membro. */
  function recheckCalls() {
    for (const [ws, client] of clients) {
      const { voice, userId } = client;
      if (!voice || (mayCall(db, userId, voice.channelId) && can(db, userId, voice.channelId, P.SPEAK) === client.speak)) continue;
      setVoice(ws, client, null);
      send(ws, { type: 'call.lost' });
      onLostCall(voice.channelId, userId);
    }
  }

  server.on('upgrade', (req, socket, head) => {
    const refuse = (status: string) => socket.end(`HTTP/1.1 ${status}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n`);
    socket.on('error', () => socket.destroy());
    if (req.url !== '/ws') return refuse('404 Not Found');
    if (req.headers.origin && req.headers.origin !== origin) return refuse('403 Forbidden');
    const credentials = { cookie: req.headers.cookie, authorization: req.headers.authorization };
    const user = userFrom(db, credentials);
    if (!user) return refuse('401 Unauthorized');

    wss.handleUpgrade(req, socket, head, (ws) => {
      const wasOnline = online().has(user.id);
      const client: Client = { userId: user.id, credentials, alive: true, voice: null, speak: false, soundAt: 0 };
      clients.set(ws, client);
      ws.on('pong', () => (client.alive = true));
      ws.on('error', () => ws.terminate());
      ws.on('message', (data) => onMessage(ws, client, String(data)));
      ws.on('close', () => {
        if (db.isOpen) setVoice(ws, client, null);
        clients.delete(ws);
        if (!online().has(user.id) && db.isOpen) announce(user.id);
      });
      const voice = [...clients.values()].flatMap((other) => (other.voice && can(db, user.id, other.voice.channelId, P.VIEW) ? [[other.userId, other.voice]] : []));
      send(ws, { type: 'ready', presence: presence(contacts(user.id)), voice });
      if (!wasOnline) announce(user.id);
    });
  });

  const heartbeat = setInterval(() => {
    for (const [ws, client] of clients) {
      if (!client.alive) ws.terminate();
      else if (!userFrom(db, client.credentials)) ws.close(4001, 'Sessão encerrada');
      else {
        client.alive = false;
        ws.ping();
      }
    }
  }, HEARTBEAT_MS);
  heartbeat.unref();
  server.on('close', () => clearInterval(heartbeat));

  function shutdown() {
    for (const ws of clients.keys()) ws.terminate();
  }

  /** Diz a duas pessoas que acabaram de se conhecer quem delas está online. */
  function introduce(a: number, b: number) {
    announce(a, [b]);
    announce(b, [a]);
  }

  return { publish, recheckCalls, introduce, announce, contacts, dropEnded, membersOf, shutdown };
}
