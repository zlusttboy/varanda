import { Download, Pin, Search as SearchIcon } from 'lucide-react';
import { createContext, useContext, useEffect, useState, type ReactNode } from 'react';
import type { FileView } from '../../../server/files.ts';
import { EVERYONE, mentionPattern } from '../../../server/mentions.ts';
import type { Poll } from '../../../server/messages.ts';
import { api, type ChannelView, type Message, type SpaceDetail } from '../api.ts';
import { parse, type Node } from '../markup.ts';
import { Dialog, ErrorText, Field, Select, useAction } from './ui.tsx';

function Spoiler({ children }: { children: ReactNode }) {
  const [shown, setShown] = useState(false);
  if (shown) return <span className="spoiler shown">{children}</span>;
  return <button type="button" className="spoiler" onClick={() => setShown(true)}>Mostrar spoiler</button>;
}

/** Servidor ou conversa na tela: dá nome às menções e imagem aos emojis próprios. */
export const Place = createContext<SpaceDetail | null>(null);

const patterns = new WeakMap<SpaceDetail, RegExp>();
function patternFor(place: SpaceDetail): RegExp {
  let pattern = patterns.get(place);
  if (!pattern) {
    const names = mentionPattern([...place.members.map((m) => m.username), ...place.roles.filter((r) => !r.everyone).map((r) => r.name)]);
    patterns.set(place, (pattern = new RegExp(`${names.source}|:([a-z0-9_]{2,32}):`, 'giu')));
  }
  return pattern;
}

export function Emoji({ value }: { value: string }) {
  const own = useContext(Place)?.emojis.find((emoji) => `:${emoji.name}:` === value);
  return own ? <img className="emoji" src={`/api/images/${own.image}`} alt={value} title={value} /> : <>{value}</>;
}

function Words({ text }: { text: string }) {
  const place = useContext(Place);
  if (!place || !/[@:]/.test(text)) return <>{text}</>;
  const parts: ReactNode[] = [];
  let from = 0;
  for (const match of text.matchAll(patternFor(place))) {
    const [whole, name, emoji] = match;
    parts.push(text.slice(from, match.index));
    from = match.index + whole.length;
    if (emoji) parts.push(<Emoji key={from} value={whole.toLowerCase()} />);
    else {
      const person = place.members.find((m) => m.username === name.toLowerCase());
      const known = person?.display_name ?? (name.toLowerCase() === EVERYONE ? EVERYONE : place.roles.find((r) => r.name.toLowerCase() === name.toLowerCase())?.name);
      parts.push(<span key={from} className="mention" title={person?.username}>@{known}</span>);
    }
  }
  return <>{parts}{text.slice(from)}</>;
}

function render(node: Node, key: number): ReactNode {
  if (typeof node === 'string') return <Words key={key} text={node} />;
  switch (node.type) {
    case 'code': return <code key={key}>{node.text}</code>;
    case 'block': return <pre key={key} tabIndex={0}><code>{node.text}</code></pre>;
    case 'link': return <a key={key} href={node.text} target="_blank" rel="noopener noreferrer">{node.text}</a>;
    case 'bold': return <strong key={key}>{node.children.map(render)}</strong>;
    case 'italic': return <em key={key}>{node.children.map(render)}</em>;
    case 'strike': return <s key={key}>{node.children.map(render)}</s>;
    case 'quote': return <blockquote key={key}>{node.children.map(render)}</blockquote>;
    case 'spoiler': return <Spoiler key={key}>{node.children.map(render)}</Spoiler>;
  }
}
export const RichText = ({ text }: { text: string }) => <>{parse(text).map(render)}</>;

export function fileSize(bytes: number): string {
  const [value, unit] = bytes < 1024 ? [bytes, 'B'] : bytes < 1024 ** 2 ? [bytes / 1024, 'KB'] : [bytes / 1024 ** 2, 'MB'];
  return `${value.toLocaleString('pt-BR', { maximumFractionDigits: 1 })} ${unit}`;
}

export function Files({ files }: { files: FileView[] }) {
  if (files.length === 0) return null;
  return (
    <ul className="files">
      {files.map((file) => {
        const url = `/api/files/${file.id}`;
        const kind = file.type.split('/')[0];
        return (
          <li key={file.id}>
            {kind === 'image' ? <a href={url} target="_blank" rel="noopener"><img src={url} alt={file.name} loading="lazy" /></a>
              : kind === 'video' ? <video src={url} controls preload="metadata" aria-label={file.name} />
              : kind === 'audio' ? <><span>{file.name}</span><audio src={url} controls preload="metadata" aria-label={file.name} /></>
              : <a className="file" href={url} download={file.name}><Download /><span>{file.name}</span><small>{fileSize(file.size)}</small></a>}
          </li>
        );
      })}
    </ul>
  );
}

export function PollView({ poll, me, onVote }: { poll: Poll; me: number; onVote: (options: number[]) => void }) {
  const voters = new Set(poll.options.flatMap((option) => option.users)).size;
  const mine = poll.options.filter((option) => option.users.includes(me)).map((option) => option.id);
  const toggle = (id: number) => {
    if (mine.includes(id)) return onVote(mine.filter((other) => other !== id));
    onVote(poll.multiple ? [...mine, id] : [id]);
  };
  return (
    <div className="poll" role="group" aria-label={poll.multiple ? 'Enquete, pode marcar várias opções' : 'Enquete, uma opção'}>
      {poll.options.map((option) => (
        <button key={option.id} type="button" aria-pressed={mine.includes(option.id)} onClick={() => toggle(option.id)}>
          <span className="bar" style={{ width: `${voters ? (option.users.length / voters) * 100 : 0}%` }} />
          <span>{option.label}</span>
          <span>{option.users.length}</span>
        </button>
      ))}
      <small>{voters === 1 ? '1 pessoa votou' : `${voters} pessoas votaram`}{poll.multiple && ', pode marcar várias'}</small>
    </div>
  );
}

export function NewPoll({ onCreate, onClose }: { onCreate: (body: string, poll: { options: string[]; multiple: boolean }) => Promise<unknown>; onClose: () => void }) {
  const { run, error, busy } = useAction();
  return (
    <Dialog title="Criar enquete" onClose={onClose}>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          const form = new FormData(event.currentTarget);
          const options = String(form.get('options')).split('\n').map((line) => line.trim()).filter(Boolean);
          void run(() => onCreate(String(form.get('question')), { options, multiple: form.has('multiple') })).then((ok) => ok && onClose());
        }}
      >
        <Field label="Pergunta" name="question" required maxLength={300} data-autofocus />
        <div className="field">
          <label htmlFor="opcoes">Opções</label>
          <textarea id="opcoes" name="options" rows={4} required aria-describedby="opcoes-dica" />
          <small id="opcoes-dica">Uma por linha, de 2 a 10.</small>
        </div>
        <label className="check"><input type="checkbox" name="multiple" />Deixar marcar várias opções</label>
        <ErrorText>{error}</ErrorText>
        <div className="actions"><button disabled={busy}>Criar enquete</button></div>
      </form>
    </Dialog>
  );
}

const EMOJIS = [...'👍👎😂🤣😍🥰😎🤔😮😢😭😡🥳🤯😴🙄👀🙏👏💪🤝🔥🎉💯✨💔💚🎮🎵🍕🍻🚀'];

export function EmojiPicker({ title, onPick, onClose }: { title: string; onPick: (emoji: string) => void; onClose: () => void }) {
  const own = useContext(Place)?.emojis.map((emoji) => `:${emoji.name}:`) ?? [];
  return (
    <Dialog title={title} onClose={onClose}>
      <div className="emojis">
        {[...own, ...EMOJIS].map((emoji) => <button key={emoji} type="button" className="icon" onClick={() => { onPick(emoji); onClose(); }}><Emoji value={emoji} /></button>)}
      </div>
    </Dialog>
  );
}

const stamp = new Intl.DateTimeFormat('pt-BR', { dateStyle: 'short', timeStyle: 'short' });

function Results({ messages, channels, onOpen }: { messages: Message[]; channels?: ChannelView[]; onOpen: (message: Message) => void }) {
  return (
    <ul className="results">
      {messages.map((message) => (
        <li key={message.id}>
          <div className="meta">
            <strong>{message.author_name}</strong>
            <time dateTime={new Date(message.created_at).toISOString()}>{stamp.format(message.created_at)}</time>
          </div>
          {channels && <small>em {channels.find((c) => c.id === message.channel_id)?.name}</small>}
          {message.body && <div className="text"><RichText text={message.body} /></div>}
          {message.files.length > 0 && <small>{message.files.map((file) => file.name).join(', ')}</small>}
          <button type="button" className="link" onClick={() => onOpen(message)}>Ver na conversa</button>
        </li>
      ))}
    </ul>
  );
}

export function Pins({ channel, onOpen, onClose }: { channel: ChannelView; onOpen: (message: Message) => void; onClose: () => void }) {
  const [messages, setMessages] = useState<Message[] | null>(null);
  const { run, error } = useAction();
  useEffect(() => {
    void run(async () => setMessages((await api<{ messages: Message[] }>('GET', `/api/channels/${channel.id}/pins`)).messages));
  }, []);
  return (
    <Dialog title={`Fixadas em ${channel.name}`} onClose={onClose}>
      <ErrorText>{error}</ErrorText>
      {messages?.length === 0 && <p>Nenhuma mensagem fixada. Quem modera o canal pode fixar pelo botão <Pin aria-label="Fixar" /> da mensagem.</p>}
      {messages && <Results messages={messages} onOpen={onOpen} />}
    </Dialog>
  );
}

export function Search({ detail, onOpen, onClose }: { detail: SpaceDetail; onOpen: (message: Message) => void; onClose: () => void }) {
  const [page, setPage] = useState<{ messages: Message[]; more: boolean } | null>(null);
  const [query, setQuery] = useState('');
  const { run, error, busy } = useAction();
  const fetchPage = (search: string) => api<{ messages: Message[]; more: boolean }>('GET', `/api/spaces/${detail.space.id}/search?${search}`);
  return (
    <Dialog title="Buscar mensagens" wide onClose={onClose}>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          const params = new URLSearchParams();
          for (const [key, value] of new FormData(event.currentTarget)) if (value) params.set(key, String(value));
          setQuery(params.toString());
          void run(async () => setPage(await fetchPage(params.toString())));
        }}
      >
        <Field label="Palavras" name="q" maxLength={200} data-autofocus />
        <div className="pair">
          <Select label="De" name="from">
            <option value="">Qualquer pessoa</option>
            {detail.members.map((member) => <option key={member.id} value={member.id}>{member.display_name}</option>)}
          </Select>
          <Select label="Canal" name="channel">
            <option value="">Todos</option>
            {detail.channels.filter((c) => c.kind !== 'voice').map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}
          </Select>
        </div>
        <label className="check"><input type="checkbox" name="has" value="file" />Só com arquivo</label>
        <label className="check"><input type="checkbox" name="mentions" value="me" />Só as que me mencionam</label>
        <ErrorText>{error}</ErrorText>
        <div className="actions"><button disabled={busy}><SearchIcon />Buscar</button></div>
      </form>
      <p role="status" className={page?.messages.length === 0 ? '' : 'sr-only'}>
        {page && (page.messages.length === 0 ? 'Nada encontrado. Tente menos palavras ou tire um filtro.' : `${page.messages.length} mensagens encontradas`)}
      </p>
      {page && page.messages.length > 0 && <Results messages={page.messages} channels={detail.channels} onOpen={onOpen} />}
      {page?.more && (
        <button type="button" className="quiet" disabled={busy} onClick={() => void run(async () => {
          const next = await fetchPage(`${query}&before=${page.messages.at(-1)!.id}`);
          setPage({ messages: [...page.messages, ...next.messages], more: next.more });
        })}>Mostrar mais</button>
      )}
    </Dialog>
  );
}
