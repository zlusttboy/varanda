import {
  Bell, BellOff, ArrowDown, ArrowLeft, Hash, ListChecks, Megaphone, MessageCircle, MessagesSquare, Paperclip, Pencil, Phone, Pin, PinOff, Reply, Search as SearchIcon, SendHorizontal, SmilePlus,
  Smile, Trash2, Users, X,
} from 'lucide-react';
import { useEffect, useEffectEvent, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import { EVERYONE } from '../../../server/mentions.ts';
import { P } from '../../../server/permissions.ts';
import { api, type ChannelView, type FileView, type Message, type SpaceDetail, type User } from '../api.ts';
import { useLive } from '../live.ts';
import { plain } from '../markup.ts';
import { nameColor } from './Members.tsx';
import { moment } from './Moderation.tsx';
import { Emoji, EmojiPicker, Files, NewPoll, PollView, RichText } from './Rich.tsx';
import { Avatar, Confirm, ErrorText, useAction } from './ui.tsx';

type Page = { messages: Message[]; more: boolean };
type Draft = { body: string; files: FileView[]; replyTo?: Message };
type Pending = Draft & { nonce: string; error?: string };
type Upload = { key: string; name: string; file?: FileView; error?: string };

const time = new Intl.DateTimeFormat('pt-BR', { hour: '2-digit', minute: '2-digit' });
const day = new Intl.DateTimeFormat('pt-BR', { weekday: 'long', day: 'numeric', month: 'long' });
const GROUP_MS = 5 * 60 * 1000;
const MAX = 4000;
const MAX_FILES = 10;
const MAX_SIZE = 25 * 1024 * 1024;
const JUMP_PAGES = 40;
const snippet = (message: { body: string }) => plain(message.body) || 'Arquivo';

/** Junta mensagens por id, em ordem; a versão de `incoming` vence. */
function merge(current: Message[], incoming: Message[]): Message[] {
  return [...new Map([...current, ...incoming].map((m) => [m.id, m])).values()].sort((a, b) => a.id - b.id);
}

export function Chat(props: {
  channel: ChannelView;
  detail: SpaceDetail;
  user: User;
  onRead: (channelId: number, mentions: number) => void;
  onBack: () => void;
  onMembers: () => void;
  onSearch: () => void;
  onAlerts: () => void;
  onPins: () => void;
  /** Conversa direta, em vez de canal de servidor. */
  direct: boolean;
  /** Quantas pessoas estão na chamada desta conversa direta. */
  calling: number;
  onCall: () => void;
  thread: number | null;
  onThread: (messageId: number | null) => void;
  jumpTo: number | null;
  onJumped: () => void;
  onJump: (messageId: number) => void;
}) {
  const { channel, user, detail, thread } = props;
  const path = `/api/channels/${channel.id}`;
  const history = `${path}/messages?${thread === null ? '' : `thread=${thread}&`}`;
  const [messages, setMessages] = useState<Message[] | null>(null);
  const [more, setMore] = useState(false);
  const [pending, setPending] = useState<Pending[]>([]);
  const [typing, setTyping] = useState<Record<number, { name: string; until: number }>>({});
  const [below, setBelow] = useState(false);
  const [removing, setRemoving] = useState<Message | null>(null);
  const [reacting, setReacting] = useState<Message | null>(null);
  const [replyTo, setReplyTo] = useState<Message | undefined>();
  const [polling, setPolling] = useState(false);
  const [notice, setNotice] = useState('');
  const list = useRef<HTMLOListElement>(null);
  const uploads = useUploads(channel.id);
  const loader = useAction();
  const scroller = useRef<HTMLDivElement>(null);
  const atBottom = useRef(true);
  const olderHeight = useRef<number | null>(null);
  const lastRead = useRef(0);
  const known = useRef<Message[]>([]);
  known.current = messages ?? [];

  /** Busca a página mais nova. Também corrige edições e remoções perdidas durante uma queda. */
  async function refresh() {
    const before = known.current;
    const old = new Set(before.map((m) => m.id));
    const page = await api<Page>('GET', history);
    const first = page.messages[0]?.id ?? Infinity;
    // Sem sobreposição haveria um buraco no meio: recomeça pela página nova.
    const overlaps = before.length > 0 && first <= before.at(-1)!.id;
    setMessages((now) => {
      const arrived = (now ?? []).filter((m) => !old.has(m.id));
      const earlier = overlaps ? (now ?? []).filter((m) => m.id < first) : [];
      return merge([...earlier, ...page.messages], arrived);
    });
    if (!overlaps) setMore(page.more);
  }
  const load = useEffectEvent(() => void loader.run(refresh));
  useEffect(() => load(), []);

  useLive((event) => {
    if (event.type === 'ready') load();
    if (event.type === 'message.created' && event.message.channel_id === channel.id && event.message.thread_id === thread) {
      const { message } = event;
      setMessages((now) => merge(now ?? [], [message]));
      if (message.author_id === user.id) setPending((all) => all.filter((p) => p.nonce !== message.nonce));
      setTyping(({ [message.author_id]: _, ...rest }) => rest);
    }
    if (event.type === 'message.updated') {
      const { message } = event;
      setMessages((now) => now && now.map((m) => {
        if (m.id === message.id) return message;
        return m.reply?.id === message.id ? { ...m, reply: { ...m.reply, body: message.body } } : m;
      }));
    }
    if (event.type === 'message.deleted') {
      if (event.id === thread) return props.onThread(null);
      setMessages((now) => now && now.filter((m) => m.id !== event.id).map((m) => (m.reply?.id === event.id ? { ...m, reply: null } : m)));
      setReplyTo((now) => (now?.id === event.id ? undefined : now));
    }
    if (event.type === 'typing' && event.channelId === channel.id && event.userId !== user.id) {
      setTyping((now) => ({ ...now, [event.userId]: { name: event.name, until: Date.now() + 5000 } }));
    }
  });

  useEffect(() => {
    if (Object.keys(typing).length === 0) return;
    const timer = setInterval(
      () => setTyping((now) => Object.fromEntries(Object.entries(now).filter(([, t]) => t.until > Date.now()))),
      1000,
    );
    return () => clearInterval(timer);
  }, [typing]);

  const last = messages?.at(-1)?.id ?? 0;
  const markRead = useEffectEvent(() => {
    if (!last || last === lastRead.current || !atBottom.current || document.visibilityState !== 'visible') return;
    lastRead.current = last;
    api<{ mentions: number }>('POST', `${path}/read`, { messageId: last, thread: thread ?? undefined })
      .then(({ mentions }) => props.onRead(channel.id, mentions), () => (lastRead.current = 0));
  });

  // Mantém o ponto de leitura ao carregar o histórico; só acompanha o fim quem já estava nele.
  useLayoutEffect(() => {
    const box = scroller.current!;
    if (olderHeight.current !== null) {
      box.scrollTop += box.scrollHeight - olderHeight.current;
      olderHeight.current = null;
    } else if (atBottom.current) box.scrollTop = box.scrollHeight;
    else if (last > lastRead.current) setBelow(true);
    markRead();
  }, [messages, pending]);

  useEffect(() => {
    const onVisible = () => markRead();
    document.addEventListener('visibilitychange', onVisible);
    return () => document.removeEventListener('visibilitychange', onVisible);
  }, []);

  // Imagens mudam a altura depois de carregar; quem está no fim continua no fim.
  useEffect(() => {
    const observer = new ResizeObserver(() => {
      if (atBottom.current) scroller.current!.scrollTop = scroller.current!.scrollHeight;
    });
    observer.observe(list.current!);
    return () => observer.disconnect();
  }, []);

  /** Leva a uma mensagem, buscando o histórico até chegar nela. */
  const jump = useEffectEvent((id: number) => void loader.run(async () => {
    setNotice('');
    let all = known.current;
    let hasMore = more;
    for (let i = 0; i < JUMP_PAGES && hasMore && all.length > 0 && all[0].id > id; i++) {
      const page = await api<Page>('GET', `${history}before=${all[0].id}`);
      all = merge(page.messages, all);
      hasMore = page.more;
    }
    if (!all.some((m) => m.id === id)) {
      return setNotice(hasMore ? 'Essa mensagem é antiga demais para abrir daqui.' : 'Essa mensagem não existe mais.');
    }
    atBottom.current = false;
    setMore(hasMore);
    setMessages((now) => merge(all, now ?? []));
    requestAnimationFrame(() => {
      const row = document.getElementById(`m-${id}`);
      row?.scrollIntoView({ block: 'center' });
      row?.focus({ preventScroll: true });
    });
  }));
  const loaded = messages !== null;
  useEffect(() => {
    if (!loaded || loader.busy || props.jumpTo === null) return;
    jump(props.jumpTo);
    props.onJumped();
  }, [loaded, loader.busy, props.jumpTo]);

  const act = (action: () => Promise<{ message: Message }>) => {
    setNotice('');
    action().then(({ message }) => setMessages((now) => merge(now ?? [], [message])), (cause: Error) => setNotice(cause.message));
  };
  const react = (message: Message, emoji: string) => {
    const mine = message.reactions.some((r) => r.emoji === emoji && r.users.includes(user.id));
    act(() => api(mine ? 'DELETE' : 'PUT', `/api/messages/${message.id}/reactions`, { emoji }));
  };

  function loadOlder() {
    if (!more || loader.busy || !messages?.length) return;
    void loader.run(async () => {
      const page = await api<Page>('GET', `${history}before=${messages[0].id}`);
      olderHeight.current = scroller.current!.scrollHeight;
      setMore(page.more);
      setMessages((now) => merge(page.messages, now ?? []));
    });
  }

  function onScroll() {
    const box = scroller.current!;
    atBottom.current = box.scrollHeight - box.scrollTop - box.clientHeight < 60;
    if (atBottom.current) {
      setBelow(false);
      markRead();
    }
    if (box.scrollTop < 200 && !loader.error) loadOlder();
  }

  function toBottom() {
    atBottom.current = true;
    setBelow(false);
    scroller.current!.scrollTop = scroller.current!.scrollHeight;
    markRead();
  }

  async function send(item: Pending) {
    const { nonce, body, files, replyTo: target } = item;
    atBottom.current = true;
    setPending((all) => [...all.filter((p) => p.nonce !== nonce), { ...item, error: undefined }]);
    try {
      const { message } = await api<{ message: Message }>('POST', `${path}/messages`, {
        body, nonce, files: files.map((file) => file.id), replyTo: target?.id, thread: thread ?? undefined,
      });
      setMessages((now) => merge(now ?? [], [message]));
      setPending((all) => all.filter((p) => p.nonce !== nonce));
    } catch (cause) {
      const error = (cause as Error).message;
      setPending((all) => all.map((p) => (p.nonce === nonce ? { ...p, error } : p)));
    }
  }

  const jumpHere = props.onJump;
  const names = Object.values(typing).map((t) => t.name);
  const mutedUntil = detail.members.find((member) => member.id === user.id)?.muted_until;
  const canWrite = Boolean(channel.perms & (channel.kind === 'news' ? P.MANAGE_MESSAGES : P.SEND));
  const Icon = props.direct ? MessageCircle : channel.kind === 'news' ? Megaphone : Hash;

  return (
    <main
      className="chat"
      onDragOver={(event) => { if (canWrite && event.dataTransfer.types.includes('Files')) event.preventDefault(); }}
      onDrop={(event) => {
        if (!canWrite || event.dataTransfer.files.length === 0) return;
        event.preventDefault();
        uploads.add(event.dataTransfer.files);
      }}
    >
      <header>
        {thread === null
          ? <button type="button" className="icon mobile" aria-label="Voltar para os canais" onClick={props.onBack}><ArrowLeft /></button>
          : <button type="button" className="icon" aria-label={`Voltar para ${channel.name}`} onClick={() => props.onThread(null)}><ArrowLeft /></button>}
        {thread === null ? <Icon aria-hidden="true" /> : <MessagesSquare aria-hidden="true" />}
        <h1>{thread === null ? channel.name : `Tópico em ${channel.name}`}</h1>
        {props.direct && thread === null && Boolean(channel.perms & P.CONNECT) && (
          props.calling > 0
            ? <button type="button" className="quiet" onClick={props.onCall}><Phone />Na chamada: {props.calling}</button>
            : <button type="button" className="icon" aria-label="Fazer chamada" title="Fazer chamada" onClick={props.onCall}><Phone /></button>
        )}
        <button type="button" className="icon wide-only" aria-label="Mensagens fixadas" title="Mensagens fixadas" onClick={props.onPins}><Pin /></button>
        {thread === null && <button type="button" className="icon wide-only" aria-label="Avisos" title="Avisos" onClick={props.onAlerts}>{(channel.alert ?? detail.alert) === 'none' ? <BellOff /> : <Bell />}</button>}
        <button type="button" className="icon" aria-label="Buscar mensagens" title="Buscar mensagens" onClick={props.onSearch}><SearchIcon /></button>
        <button type="button" className="icon mobile" aria-label="Ver membros" onClick={props.onMembers}><Users /></button>
      </header>

      <div className="scroller" ref={scroller} onScroll={onScroll} tabIndex={0} aria-label={`Conversa em ${channel.name}`}>
        {more && <button type="button" className="quiet older" disabled={loader.busy} onClick={loadOlder}>Carregar mensagens antigas</button>}
        {loader.error && (
          <div className="notice"><ErrorText>{loader.error}</ErrorText>
            <button type="button" className="quiet" onClick={() => (messages ? loadOlder() : load())}>Tentar de novo</button></div>
        )}
        {messages?.length === 0 && pending.length === 0 && (
          <div className="empty">
            <h2>Ninguém falou nada aqui ainda</h2>
            {canWrite && <p>Escreva a primeira mensagem{props.direct ? '' : ` de ${channel.name}`}.</p>}
          </div>
        )}
        <ol ref={list} role="log" aria-busy={messages === null}>
          {messages?.map((message, i) => {
            const previous = messages[i - 1];
            const newDay = !previous || new Date(previous.created_at).toDateString() !== new Date(message.created_at).toDateString();
            const grouped = !newDay && previous.author_id === message.author_id && message.created_at - previous.created_at < GROUP_MS && !message.reply;
            return (
              <Row
                key={message.id}
                message={message}
                day={newDay ? day.format(message.created_at) : undefined}
                grouped={grouped}
                color={nameColor(detail, message.author_id)}
                canEdit={message.author_id === user.id && canWrite && !message.poll}
                canDelete={message.author_id === user.id || Boolean(channel.perms & P.MANAGE_MESSAGES)}
                canPin={Boolean(channel.perms & P.MANAGE_MESSAGES)}
                canReply={canWrite}
                me={user.id}
                onThread={thread === null && (canWrite || message.thread) ? () => props.onThread(message.id) : undefined}
                onVote={(options) => act(() => api('PUT', `/api/messages/${message.id}/vote`, { options }))}
                names={detail.members}
                onReply={() => { setReplyTo(message); document.getElementById('mensagem')?.focus(); }}
                onJump={jumpHere}
                onPin={() => act(() => api(message.pinned ? 'DELETE' : 'PUT', `/api/messages/${message.id}/pin`))}
                onPickEmoji={() => setReacting(message)}
                onReact={(emoji) => react(message, emoji)}
                onDelete={() => setRemoving(message)}
                onEdited={(edited) => setMessages((now) => merge(now ?? [], [edited]))}
              />
            );
          })}
          {pending.map((item) => (
            <li key={item.nonce} className="message pending">
              <Avatar person={user} />
              <div className="body">
                <div className="text">{item.body}</div>
                {item.files.length > 0 && <small>{item.files.map((file) => file.name).join(', ')}</small>}
                {item.error ? (
                  <div className="failed" role="alert">
                    <span>Não enviada. {item.error}</span>
                    <button type="button" className="link" onClick={() => send(item)}>Tentar de novo</button>
                    <button type="button" className="link" onClick={() => setPending((all) => all.filter((p) => p !== item))}>Descartar</button>
                  </div>
                ) : <small>Enviando…</small>}
              </div>
            </li>
          ))}
        </ol>
      </div>

      <div className="composer">
        {below && <button type="button" className="jump" onClick={toBottom}><ArrowDown />Mensagens novas</button>}
        <p className="typing" role="status">
          {names.length === 1 && `${names[0]} está digitando…`}
          {names.length === 2 && `${names[0]} e ${names[1]} estão digitando…`}
          {names.length > 2 && 'Várias pessoas estão digitando…'}
        </p>
        <ErrorText>{notice}</ErrorText>
        {canWrite ? (
          <Composer
            channel={channel}
            placeholder={thread !== null ? 'Responda no tópico' : `Escreva ${props.direct ? 'para' : 'em'} ${channel.name}`}
            draftKey={`rascunho-${channel.id}${thread === null ? '' : `-${thread}`}`}
            detail={detail}
            onPoll={() => setPolling(true)}
            uploads={uploads}
            replyTo={replyTo}
            onCancelReply={() => setReplyTo(undefined)}
            onSend={(body, files) => {
              void send({ nonce: crypto.randomUUID(), body, files, replyTo });
              setReplyTo(undefined);
            }}
          />
        ) : (
          <p className="readonly">{mutedUntil ? `Você está em silêncio neste servidor até ${moment(mutedUntil)}.` : props.direct ? 'Esta conversa não recebe novas mensagens.' : 'Você pode ler este canal, mas não escrever nele.'}</p>
        )}
      </div>

      {polling && (
        <NewPoll onClose={() => setPolling(false)} onCreate={async (body, poll) => {
          atBottom.current = true;
          const { message } = await api<{ message: Message }>('POST', `${path}/messages`, { body, poll, thread: thread ?? undefined });
          setMessages((now) => merge(now ?? [], [message]));
        }} />
      )}
      {reacting && <EmojiPicker title="Reagir" onPick={(emoji) => react(reacting, emoji)} onClose={() => setReacting(null)} />}
      {removing && (
        <Confirm
          title="Apagar mensagem"
          text="A mensagem some para todo mundo e não dá para recuperar."
          action="Apagar mensagem"
          onConfirm={() => api('DELETE', `/api/messages/${removing.id}`)}
          onClose={() => setRemoving(null)}
        />
      )}
    </main>
  );
}

const submits = (event: KeyboardEvent) => event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing;

/** Arquivos escolhidos sobem na hora; a mensagem só leva os que terminaram. */
function useUploads(channelId: number) {
  const [items, setItems] = useState<Upload[]>([]);
  const [error, setError] = useState('');
  const patch = (key: string, change: Partial<Upload>) =>
    setItems((all) => all.map((item) => (item.key === key ? { ...item, ...change } : item)));
  function add(chosen: Iterable<File>) {
    const room = MAX_FILES - items.length;
    const picked = [...chosen];
    setError(picked.length > room ? `Uma mensagem leva até ${MAX_FILES} arquivos. Os que passaram disso ficaram de fora.` : '');
    for (const file of picked.slice(0, room)) {
      const key = crypto.randomUUID();
      const tooBig = file.size > MAX_SIZE;
      setItems((all) => [...all, { key, name: file.name, error: tooBig ? 'passa de 25 MB' : undefined }]);
      if (tooBig) continue;
      api<{ file: FileView }>('POST', `/api/channels/${channelId}/files?name=${encodeURIComponent(file.name)}`, file).then(
        (saved) => patch(key, { file: saved.file }),
        (cause: Error) => patch(key, { error: cause.message }),
      );
    }
  }
  const remove = (key: string) => setItems((all) => all.filter((item) => item.key !== key));
  const clear = () => { setItems([]); setError(''); };
  return { items, error, add, remove, clear };
}

type Suggestion = { value: string; label: string; note?: string };

/** Sugestões para o que está sendo digitado antes do cursor: `@pessoa` ou `:emoji`. */
function suggest(before: string, detail: SpaceDetail, everyone: boolean): { start: number; options: Suggestion[] } | null {
  const token = /(?:^|[\s(])([@:])([\p{L}\p{N}_.]*)$/u.exec(before);
  if (!token || (token[1] === ':' && !token[2])) return null;
  const flat = (value: string) => value.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase();
  const query = flat(token[2]);
  const options = token[1] === ':'
    ? detail.emojis.map((emoji) => ({ value: `:${emoji.name}:`, label: emoji.name }))
    : [
        ...detail.members.map((member) => ({ value: `@${member.username}`, label: member.display_name, note: member.username })),
        ...detail.roles.filter((role) => !role.everyone).map((role) => ({ value: `@${role.name}`, label: role.name, note: 'cargo' })),
        ...(everyone ? [{ value: `@${EVERYONE}`, label: EVERYONE, note: 'avisa o canal inteiro' }] : []),
      ];
  const found = options.filter((option) => flat(option.label).includes(query) || flat(option.value).includes(query)).slice(0, 6);
  return found.length ? { start: before.length - token[2].length - 1, options: found } : null;
}

function Composer({ channel, detail, placeholder, draftKey: key, onPoll, uploads, replyTo, onCancelReply, onSend }: {
  channel: ChannelView;
  detail: SpaceDetail;
  placeholder: string;
  draftKey: string;
  onPoll: () => void;
  uploads: ReturnType<typeof useUploads>;
  replyTo?: Message;
  onCancelReply: () => void;
  onSend: (body: string, files: FileView[]) => void;
}) {
  const [body, setBody] = useState(() => localStorage.getItem(key) ?? '');
  const [caret, setCaret] = useState(body.length);
  const [active, setActive] = useState(0);
  const [dismissed, setDismissed] = useState(false);
  const [picking, setPicking] = useState(false);
  const input = useRef<HTMLTextAreaElement>(null);
  const found = dismissed ? null : suggest(body.slice(0, caret), detail, Boolean(channel.perms & P.MANAGE_MESSAGES));
  const lastTyping = useRef(0);
  const picker = useRef<HTMLInputElement>(null);
  const clean = body.trim();
  const files = uploads.items.flatMap((item) => item.file ?? []);
  const ready = clean.length <= MAX && files.length === uploads.items.length && (clean !== '' || files.length > 0);

  function change(value: string) {
    setBody(value);
    if (value) localStorage.setItem(key, value);
    else localStorage.removeItem(key);
    if (value.trim() && Date.now() - lastTyping.current > 3000) {
      lastTyping.current = Date.now();
      api('POST', `/api/channels/${channel.id}/typing`).catch(() => {});
    }
  }
  /** Troca o trecho a partir de `start` até o cursor e deixa o cursor depois dele. */
  function insert(value: string, start: number) {
    const next = `${body.slice(0, start)}${value} `;
    change(next + body.slice(caret));
    setCaret(next.length);
    setDismissed(true);
    requestAnimationFrame(() => {
      input.current?.focus();
      input.current?.setSelectionRange(next.length, next.length);
    });
  }
  function submit() {
    if (!ready) return;
    onSend(clean, files);
    uploads.clear();
    lastTyping.current = 0;
    change('');
  }
  return (
    <form onSubmit={(event) => { event.preventDefault(); submit(); }}>
      {replyTo && (
        <div className="replying">
          <Reply aria-hidden="true" />
          <span>Respondendo a <strong>{replyTo.author_name}</strong>: {snippet(replyTo)}</span>
          <button type="button" className="icon" aria-label="Cancelar resposta" onClick={onCancelReply}><X /></button>
        </div>
      )}
      {uploads.items.length > 0 && (
        <ul className="uploads" aria-label="Arquivos da mensagem">
          {uploads.items.map((item) => (
            <li key={item.key}>
              <span>{item.name}</span>
              <small className={item.error ? 'error' : ''} role="status">{item.error ?? (item.file ? 'pronto' : 'enviando…')}</small>
              <button type="button" className="icon" aria-label={`Tirar ${item.name}`} onClick={() => uploads.remove(item.key)}><X /></button>
            </li>
          ))}
        </ul>
      )}
      <ErrorText>{uploads.error}</ErrorText>
      <input ref={picker} type="file" multiple hidden onChange={(event) => { uploads.add(event.target.files ?? []); event.target.value = ''; }} />
      <button type="button" className="icon attach" aria-label="Anexar arquivos" title="Anexar arquivos" onClick={() => picker.current!.click()}><Paperclip /></button>
      <button type="button" className="icon attach" aria-label="Criar enquete" title="Criar enquete" onClick={onPoll}><ListChecks /></button>
      <button type="button" className="icon attach wide-only" aria-label="Colocar emoji" title="Colocar emoji" onClick={() => setPicking(true)}><Smile /></button>
      {picking && <EmojiPicker title="Colocar emoji" onPick={(emoji) => insert(emoji, caret)} onClose={() => setPicking(false)} />}
      {found && (
        <ul className="suggestions" id="sugestoes" role="listbox" aria-label="Sugestões">
          {found.options.map((option, i) => (
            <li key={option.value} id={`sugestao-${i}`} role="option" aria-selected={i === active} onPointerDown={(event) => { event.preventDefault(); insert(option.value, found.start); }}>
              {option.value.startsWith(':') && <Emoji value={option.value} />}
              <strong>{option.label}</strong>
              {option.note && <small>{option.note}</small>}
            </li>
          ))}
        </ul>
      )}
      <textarea
        ref={input}
        id="mensagem"
        rows={1}
        role="combobox"
        aria-autocomplete="list"
        aria-expanded={Boolean(found)}
        aria-controls="sugestoes"
        aria-activedescendant={found ? `sugestao-${active}` : undefined}
        onSelect={(event) => setCaret(event.currentTarget.selectionStart)}
        onPaste={(event) => {
          if (event.clipboardData.files.length === 0) return;
          event.preventDefault();
          uploads.add(event.clipboardData.files);
        }}
        value={body}
        aria-label={placeholder}
        placeholder={placeholder}
        onChange={(event) => {
          change(event.target.value);
          setCaret(event.target.selectionStart);
          setActive(0);
          setDismissed(false);
        }}
        onKeyDown={(event) => {
          if (found && !event.nativeEvent.isComposing) {
            const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
            const pick = (event.key === 'Enter' && !event.shiftKey) || event.key === 'Tab';
            if (step) setActive((active + step + found.options.length) % found.options.length);
            else if (pick) insert(found.options[active].value, found.start);
            else if (event.key === 'Escape') setDismissed(true);
            if (step || pick || event.key === 'Escape') return event.preventDefault();
          }
          if (event.key === 'Escape' && replyTo) onCancelReply();
          if (!submits(event)) return;
          event.preventDefault();
          submit();
        }}
      />
      {clean.length > MAX - 200 && (
        <small className={clean.length > MAX ? 'error' : ''} role="status">{MAX - clean.length} caracteres restantes</small>
      )}
      <button className="send" aria-label="Enviar mensagem" disabled={!ready}><SendHorizontal /></button>
    </form>
  );
}

function Row(props: {
  message: Message;
  day?: string;
  grouped: boolean;
  color?: string;
  canEdit: boolean;
  canDelete: boolean;
  canPin: boolean;
  canReply: boolean;
  me: number;
  names: { id: number; display_name: string }[];
  onReply: () => void;
  onThread?: () => void;
  onVote: (options: number[]) => void;
  onJump: (id: number) => void;
  onPin: () => void;
  onPickEmoji: () => void;
  onReact: (emoji: string) => void;
  onDelete: () => void;
  onEdited: (message: Message) => void;
}) {
  const { message } = props;
  const [draft, setDraft] = useState<string | null>(null);
  const { run, error, busy } = useAction();
  const save = async () => {
    const body = draft!.trim();
    if (!body && message.files.length === 0) return;
    const ok = body === message.body || (await run(async () => {
      props.onEdited((await api<{ message: Message }>('PATCH', `/api/messages/${message.id}`, { body })).message);
    }));
    if (ok) setDraft(null);
  };
  return (
    // tabIndex: no celular, tocar na mensagem dá foco a ela e mostra os botões.
    <li id={`m-${message.id}`} className={`message${props.grouped ? ' grouped' : ''}${message.mentions.includes(props.me) ? ' mentioned' : ''}`} tabIndex={-1}>
      {props.day && <h2 className="day">{props.day}</h2>}
      {!props.grouped && <Avatar person={{ id: message.author_id, display_name: message.author_name, avatar: message.author_avatar }} />}
      <div className="body">
        <div className={props.grouped ? 'sr-only' : 'meta'}>
          {props.color && <i className="swatch" style={{ background: props.color }} />}
          <strong>{message.author_name}</strong>
          {message.author_bot === 1 && <small>robô</small>}
          <time dateTime={new Date(message.created_at).toISOString()}>{time.format(message.created_at)}</time>
        </div>
        {message.pinned === 1 && <small className="pinned"><Pin aria-hidden="true" />Fixada</small>}
        {message.reply && (
          <button type="button" className="quoted" onClick={() => props.onJump(message.reply!.id)}>
            <Reply aria-label="Em resposta a" /><strong>{message.reply.author_name}</strong><span>{snippet(message.reply)}</span>
          </button>
        )}
        {draft === null ? (
          (message.body || message.edited_at) && <div className="text"><RichText text={message.body} />{message.edited_at && <small> (editada)</small>}</div>
        ) : (
          <form className="edit" onSubmit={(event) => { event.preventDefault(); void save(); }}>
            <textarea
              autoFocus
              aria-label="Editar mensagem"
              value={draft}
              maxLength={MAX}
              onChange={(event) => setDraft(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Escape') setDraft(null);
                if (submits(event)) {
                  event.preventDefault();
                  void save();
                }
              }}
            />
            <ErrorText>{error}</ErrorText>
            <div className="actions">
              <button type="button" className="quiet" onClick={() => setDraft(null)}>Cancelar</button>
              <button disabled={busy || (!draft.trim() && message.files.length === 0)}>Salvar</button>
            </div>
          </form>
        )}
        {message.poll && <PollView poll={message.poll} me={props.me} onVote={props.onVote} />}
        <Files files={message.files} />
        {message.reactions.length > 0 && (
          <ul className="reactions">
            {message.reactions.map(({ emoji, users }) => {
              const who = users.map((id) => props.names.find((m) => m.id === id)?.display_name ?? 'alguém que saiu').join(', ');
              return (
                <li key={emoji}>
                  <button type="button" aria-pressed={users.includes(props.me)} aria-label={`${emoji}, ${users.length}: ${who}`} title={who}
                    onClick={() => props.onReact(emoji)}><Emoji value={emoji} /> {users.length}</button>
                </li>
              );
            })}
          </ul>
        )}
        {message.thread && props.onThread && (
          <button type="button" className="link thread" onClick={props.onThread}>
            <MessagesSquare aria-hidden="true" />{message.thread.count === 1 ? '1 mensagem no tópico' : `${message.thread.count} mensagens no tópico`}
          </button>
        )}
      </div>
      {draft === null && (
        <div className="message-tools">
          {props.onThread && <button type="button" className="icon" aria-label="Abrir tópico" title="Abrir tópico" onClick={props.onThread}><MessagesSquare /></button>}
          <button type="button" className="icon" aria-label="Reagir" title="Reagir" onClick={props.onPickEmoji}><SmilePlus /></button>
          {props.canReply && <button type="button" className="icon" aria-label="Responder" title="Responder" onClick={props.onReply}><Reply /></button>}
          {props.canPin && (
            <button type="button" className="icon" aria-label={message.pinned ? 'Desafixar' : 'Fixar'} title={message.pinned ? 'Desafixar' : 'Fixar'} onClick={props.onPin}>
              {message.pinned ? <PinOff /> : <Pin />}
            </button>
          )}
          {props.canEdit && <button type="button" className="icon" aria-label="Editar mensagem" onClick={() => setDraft(message.body)}><Pencil /></button>}
          {props.canDelete && <button type="button" className="icon" aria-label="Apagar mensagem" onClick={props.onDelete}><Trash2 /></button>}
        </div>
      )}
    </li>
  );
}
