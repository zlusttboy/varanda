import { useEffect, useEffectEvent, useRef, useState } from 'react';
import type { Mode } from '../../server/auth.ts';
import type { Direct } from '../../server/people.ts';
import { api, ApiError, type ChannelView, type Message, type SpaceDetail, type SpaceSummary, type User } from './api.ts';
import { Auth, ResetPassword } from './components/Auth.tsx';
import { clearNotice, join, leave, useCall } from './call.ts';
import { CallStage, type Voices } from './components/Call.tsx';
import { Chat } from './components/Chat.tsx';
import { Alerts } from './components/Alerts.tsx';
import { Members } from './components/Members.tsx';
import { Moderate } from './components/Moderation.tsx';
import { directTitle, Friends, GroupSettings, NewGroup } from './components/People.tsx';
import { MyProfile, PersonCard } from './components/Profile.tsx';
import { Pins, Place, Search } from './components/Rich.tsx';
import { CategorySettings, ChannelSettings, Invite, NewChannel, NewSpace, SpaceSettings } from './components/Settings.tsx';
import { Sidebar, type Panel } from './components/Sidebar.tsx';
import { ErrorText, useAction } from './components/ui.tsx';
import { connect, useLive } from './live.ts';
import { renewPush } from './push.ts';
import { play } from './sound.ts';

const RING_MS = 40_000;
const codeIn = (folder: string) => new RegExp(`^/${folder}/([\\w-]+)$`).exec(location.pathname)?.[1] ?? '';

export function App() {
  const [user, setUser] = useState<User | null>();
  const [invite, setInvite] = useState(() => codeIn('convite'));
  const [reset, setReset] = useState(() => codeIn('senha'));
  const { run, error } = useAction();
  const load = () => run(async () => {
    try {
      setUser((await api<{ user: User }>('GET', '/api/me')).user);
    } catch (cause) {
      if (cause instanceof ApiError && cause.status === 401) setUser(null);
      else throw cause;
    }
  });
  useEffect(() => void load(), []);

  const clearInvite = () => {
    history.replaceState(null, '', '/');
    setInvite('');
  };
  if (reset) return <ResetPassword code={reset} onDone={() => { history.replaceState(null, '', '/'); setReset(''); void load(); }} />;
  if (error) return <main className="blank"><ErrorText>{error}</ErrorText><button onClick={load}>Tentar de novo</button></main>;
  if (user === undefined) return <main className="blank" aria-busy="true" />;
  if (!user) return <Auth invite={invite} onSignIn={(next) => { clearInvite(); setUser(next); }} />;
  return <Home user={user} invite={invite} onInviteDone={clearInvite} onUser={load} onSignedOut={() => setUser(null)} />;
}

function Home(props: { user: User; invite: string; onInviteDone: () => void; onUser: () => Promise<unknown>; onSignedOut: () => void }) {
  const { user } = props;
  const [spaces, setSpaces] = useState<SpaceSummary[] | null>(null);
  const [spaceId, setSpaceId] = useState(() => Number(localStorage.getItem('servidor')) || 0);
  const [detail, setDetail] = useState<SpaceDetail | null>(null);
  const [channelId, setChannelId] = useState(0);
  const [online, setOnline] = useState(new Map<number, Mode>());
  const [voices, setVoices] = useState<Voices>(new Map());
  const [stage, setStage] = useState(false);
  const [ringing, setRinging] = useState<{ channelId: number; spaceId: number; title: string } | null>(null);
  const { call, notice: callNotice } = useCall();
  const [personId, setPersonId] = useState<number | null>(null);
  const [connected, setConnected] = useState(true);
  const [view, setView] = useState<'channels' | 'chat' | 'members'>('channels');
  const [panel, setPanel] = useState<Panel | null>(null);
  const [editing, setEditing] = useState<number | null>(null);
  const [editingCategory, setEditingCategory] = useState<number | null>(null);
  const [pins, setPins] = useState(false);
  const [alerting, setAlerting] = useState(false);
  const [thread, setThread] = useState<number | null>(null);
  const [directs, setDirects] = useState<Direct[]>([]);
  const [directId, setDirectId] = useState<number | null>(null);
  const [directDetail, setDirectDetail] = useState<SpaceDetail | null>(null);
  const [editingGroup, setEditingGroup] = useState<number | null>(null);
  const directRequest = useRef(0);
  const [searching, setSearching] = useState(false);
  const [jumpTo, setJumpTo] = useState<number | null>(null);
  const [error, setError] = useState('');
  const request = useRef(0);

  /** Só a resposta do pedido mais recente vale, para trocas rápidas não se atropelarem. */
  async function load(wanted: number) {
    const turn = ++request.current;
    try {
      const list = (await api<{ spaces: SpaceSummary[] }>('GET', '/api/spaces')).spaces;
      const target = list.find((space) => space.id === wanted) ?? list[0];
      const next = target ? await api<SpaceDetail>('GET', `/api/spaces/${target.id}`) : null;
      if (turn !== request.current) return;
      setError('');
      setSpaces(list);
      setDetail(next);
      setSpaceId(target?.id ?? 0);
      if (target) localStorage.setItem('servidor', String(target.id));
    } catch (cause) {
      if (turn !== request.current) return;
      if (cause instanceof ApiError && cause.status === 401) props.onSignedOut();
      else setError((cause as Error).message);
    }
  }
  /** `id` 0 mostra a lista e abre a conversa mais recente, se houver. */
  async function openDirect(id: number) {
    const turn = ++directRequest.current;
    try {
      const { direct } = await api<{ direct: Direct[] }>('GET', '/api/direct');
      const target = direct.find((item) => item.id === id) ?? direct[0];
      const next = target ? await api<SpaceDetail>('GET', `/api/spaces/${target.id}`) : null;
      if (turn !== directRequest.current) return;
      setDirects(direct);
      setDirectDetail(next);
      setDirectId(target?.id ?? 0);
    } catch (cause) {
      if (turn === directRequest.current) setError((cause as Error).message);
    }
  }
  const refreshDirects = async () => {
    if (directId !== null) return openDirect(directId);
    try {
      setDirects((await api<{ direct: Direct[] }>('GET', '/api/direct')).direct);
    } catch (cause) {
      setError((cause as Error).message);
    }
  };
  async function talk(userIds: number[], name?: string) {
    const { id } = await api<{ id: number }>('POST', '/api/direct', { userIds, name });
    setThread(null);
    await openDirect(id);
    setView('chat');
  }
  const signedOut = useEffectEvent(props.onSignedOut);
  /** Endereço que chega em um aviso: /abrir/servidor/canal/mensagem. */
  const openPath = useEffectEvent(async (path: string) => {
    const [, place, inChannel, message] = /^\/abrir\/(\d+)\/(\d+)\/(\d+)$/.exec(path)?.map(Number) ?? [];
    if (!place) return;
    const { direct: talks } = await api<{ direct: Direct[] }>('GET', '/api/direct');
    setStage(false);
    if (talks.some((item) => item.id === place)) await openDirect(place);
    else {
      directRequest.current++;
      setDirectId(null);
      setChannelId(inChannel);
      await load(place);
    }
    const found = await api<{ message: Message }>('GET', `/api/messages/${message}`).catch(() => null);
    setThread(found?.message.thread_id ?? null);
    setView('chat');
    if (found) setJumpTo(message);
  });
  useEffect(() => {
    void renewPush().catch(() => {});
    const onMessage = (event: MessageEvent) => void openPath(event.data.path).catch((cause: Error) => setError(cause.message));
    navigator.serviceWorker?.addEventListener('message', onMessage);
    return () => navigator.serviceWorker?.removeEventListener('message', onMessage);
  }, []);
  const silenceEnds = detail?.members.find((member) => member.id === user.id)?.muted_until;
  useEffect(() => {
    if (!silenceEnds) return;
    // O navegador não aceita espera maior que 24 dias.
    const timer = setTimeout(() => void load(spaceId), Math.min(silenceEnds - Date.now() + 500, 2 ** 31 - 1));
    return () => clearTimeout(timer);
  }, [silenceEnds, spaceId]);
  useEffect(() => {
    if (!ringing) return;
    play('ring');
    const sound = setInterval(() => play('ring'), 2500);
    const end = setTimeout(() => setRinging(null), RING_MS);
    return () => { clearInterval(sound); clearTimeout(end); };
  }, [ringing]);
  useEffect(() => () => void leave(), []);
  const start = useEffectEvent(async () => {
    let first = spaceId;
    if (props.invite) {
      try {
        first = (await api<{ spaceId: number }>('POST', '/api/invites/accept', { code: props.invite })).spaceId;
      } catch (cause) {
        setError((cause as Error).message);
      }
      props.onInviteDone();
    }
    await load(first);
    if (location.pathname.startsWith('/abrir/')) {
      const path = location.pathname;
      history.replaceState(null, '', '/');
      await openPath(path).catch((cause: Error) => setError(cause.message));
    }
  });
  useEffect(() => {
    void start();
    return connect(setConnected, () => signedOut());
  }, []);

  const readable = detail?.channels.filter((channel) => channel.kind !== 'voice') ?? [];
  const direct = directId === null ? undefined : directs.find((item) => item.id === directId);
  const shown = directId === null ? detail : directDetail;
  const directChannel = direct && directDetail?.space.id === direct.id ? directDetail.channels[0] : undefined;
  const channel = directId === null
    ? (detail?.channels.find((c) => c.id === channelId) ?? readable[0])
    : directChannel && { ...directChannel, name: directTitle(direct!, user.id) };
  const setUnread = (id: number, unread: boolean, mentions: (now: number) => number) => {
    setDirects((all) => all.map((item) => (item.channel_id === id ? { ...item, unread } : item)));
    setDetail((now) => now && { ...now, channels: now.channels.map((c) => (c.id === id ? { ...c, unread, mentions: mentions(c.mentions) } : c)) });
  };

  useLive((event) => {
    if (event.type === 'ready') {
      setOnline(new Map(Object.entries(event.presence).map(([id, mode]) => [Number(id), mode])));
      setVoices(new Map(event.voice));
      void load(spaceId);
      void refreshDirects();
    }
    if (event.type === 'voice') {
      const { userId, state } = event;
      const next = new Map(voices);
      if (state) next.set(userId, state);
      else next.delete(userId);
      setVoices(next);
      const busy = (id: number) => [...next.values()].some((voice) => voice.channelId === id);
      if (ringing && (!busy(ringing.channelId) || next.get(user.id)?.channelId === ringing.channelId)) setRinging(null);
      const talk = state && directs.find((item) => item.channel_id === state.channelId);
      const first = talk && ![...voices.values()].some((voice) => voice.channelId === talk.channel_id);
      if (first && userId !== user.id && user.mode !== 'dnd' && call?.channelId !== talk.channel_id) {
        setRinging({ channelId: talk.channel_id, spaceId: talk.id, title: directTitle(talk, user.id) });
      }
    }
    if (event.type === 'profile.changed') {
      if (event.userId === user.id) void props.onUser();
      void load(spaceId);
      void refreshDirects();
    }
    if (event.type === 'direct.changed' || event.type === 'people.changed') void refreshDirects();
    if (event.type === 'presence') {
      setOnline((now) => {
        const next = new Map(now);
        if (event.mode) next.set(event.userId, event.mode);
        else next.delete(event.userId);
        return next;
      });
    }
    if (event.type === 'space.changed') void load(spaceId);
    if (event.type === 'message.created' && event.message.author_id !== user.id) {
      const { channel_id: id, space_id: place, thread_id: inThread, mentions } = event.message;
      if (id === channel?.id && inThread === thread) return;
      const called = mentions.includes(user.id) ? 1 : 0;
      const known = detail?.channels.find((c) => c.id === id);
      // Mensagem em tópico só acende o canal quando chama a pessoa.
      setUnread(id, inThread === null ? id !== channel?.id : Boolean(known?.unread), (now) => now + called);
      if (inThread === null || called) {
        setSpaces((all) => all && all.map((s) => (s.id === place ? { ...s, unread: s.unread || inThread === null, mentions: s.mentions + called } : s)));
      }
    }
  });

  /** Mostra a chamada, em qualquer servidor ou conversa que ela esteja. */
  async function openCall(id: number) {
    setView('chat');
    const talk = directs.find((item) => item.channel_id === id);
    if (talk) {
      await openDirect(talk.id);
      return setStage(true);
    }
    setDirectId(null);
    setChannelId(id);
    if (!detail?.channels.some((c) => c.id === id) && call?.spaceId) await load(call.spaceId);
  }

  const edited: ChannelView | undefined = detail?.channels.find((c) => c.id === editing);
  const category = detail?.categories.find((c) => c.id === editingCategory);
  const person = shown?.members.find((member) => member.id === personId);
  return (
    <Place value={shown}>
    <div className="shell" data-view={channel ? view : 'channels'}>
      <Sidebar
        user={user}
        spaces={spaces ?? []}
        detail={detail}
        directs={directs}
        directId={directId}
        onDirect={(id) => { setThread(null); setStage(false); void openDirect(id); if (id) setView('chat'); }}
        onEditGroup={(item) => setEditingGroup(item.id)}
        voices={voices}
        onOpenCall={(id) => void openCall(id)}
        channelId={channel?.id ?? null}
        onSpace={(id) => { directRequest.current++; setDirectId(null); setThread(null); void load(id); }}
        onChannel={(id) => { setChannelId(id); setThread(null); setView('chat'); }}
        onEditChannel={(c) => setEditing(c.id)}
        onEditCategory={(c) => setEditingCategory(c.id)}
        onOpen={setPanel}
        onSignOut={() => void api('POST', '/api/logout').then(props.onSignedOut, (cause: Error) => setError(cause.message))}
      />
      {shown && channel && (channel.kind === 'voice' || (stage && directId !== null)) ? (
        <CallStage key={channel.id} channel={channel} detail={shown} user={user} voices={voices} direct={directId !== null}
          onBack={() => (directId === null ? setView('channels') : setStage(false))} />
      ) : shown && channel ? (
        <Chat key={`${channel.id}-${thread}`} thread={thread} onThread={setThread} direct={directId !== null} channel={channel} detail={shown}
          calling={[...voices.values()].filter((voice) => voice.channelId === channel.id).length} onCall={() => setStage(true)} user={user} onRead={(id, left) => setUnread(id, false, () => left)}
          onBack={() => setView('channels')} onMembers={() => setView('members')} onSearch={() => setSearching(true)} onAlerts={() => setAlerting(true)} onPins={() => setPins(true)}
          jumpTo={jumpTo} onJump={setJumpTo} onJumped={() => setJumpTo(null)} />
      ) : (
        <main className="chat">
          {directId !== null && (
            <div className="empty">
              <h1>Nenhuma conversa ainda</h1>
              <p>Abra Amigos para chamar alguém.</p>
              <button type="button" onClick={() => setPanel('friends')}>Abrir amigos</button>
            </div>
          )}
          {directId === null && spaces && (
            <div className="empty">
              <h1>{detail ? 'Nenhum canal de texto por aqui' : 'Sua varanda está vazia'}</h1>
              <p>{detail ? 'Crie um canal na lista ou peça acesso a quem administra o servidor.' : 'Crie um servidor ou abra um link de convite.'}</p>
              {!detail && <button type="button" onClick={() => setPanel('new-space')}>Criar servidor</button>}
            </div>
          )}
        </main>
      )}
      {shown && <Members detail={shown} online={online} direct={directId !== null} onOpen={setPersonId} onBack={() => setView('chat')}
        onPins={channel && channel.kind !== 'voice' ? () => setPins(true) : undefined} onAlerts={() => setAlerting(true)} />}

      {(!connected || error) && (
        <div className="toast" role="status">
          {connected ? error : 'Sem conexão. Tentando voltar…'}
          {connected && <button type="button" className="link" onClick={() => load(spaceId)}>Tentar de novo</button>}
        </div>
      )}
      {connected && !error && (ringing || callNotice) && (
        <div className="toast" role={ringing ? 'alertdialog' : 'status'} aria-label={ringing ? 'Chamada recebida' : undefined}>
          {ringing ? `${ringing.title} está chamando` : callNotice}
          {ringing ? (
            <>
              <button type="button" className="link" onClick={() => { const { channelId: id, title, spaceId: place } = ringing; setRinging(null); void openCall(id); void join(id, title, place); }}>Entrar</button>
              <button type="button" className="link" onClick={() => setRinging(null)}>Agora não</button>
            </>
          ) : <button type="button" className="link" onClick={clearNotice}>Fechar</button>}
        </div>
      )}
      {panel === 'friends' && <Friends online={online} onTalk={talk} onClose={() => setPanel(null)} />}
      {panel === 'new-group' && <NewGroup onTalk={talk} onClose={() => setPanel(null)} />}
      {editingGroup !== null && directs.some((item) => item.id === editingGroup) && (
        <GroupSettings direct={directs.find((item) => item.id === editingGroup)!} onClose={() => setEditingGroup(null)} />
      )}
      {searching && shown && (
        <Search detail={shown} onClose={() => setSearching(false)} onOpen={(message) => {
          setSearching(false);
          setChannelId(message.channel_id);
          setThread(message.thread_id);
          setView('chat');
          setJumpTo(message.id);
        }} />
      )}
      {panel === 'profile' && <MyProfile user={user} onChanged={props.onUser} onClose={() => setPanel(null)} />}
      {person && shown && (
        <PersonCard key={person.id} person={person} detail={shown} mode={online.get(person.id)} viewer={user} onClose={() => setPersonId(null)}
          onTalk={directId === null ? () => void talk([person.id]).catch((cause: Error) => setError(cause.message)) : undefined}>
          {directId === null && <Moderate person={person} detail={shown} viewer={user} onClose={() => setPersonId(null)} />}
        </PersonCard>
      )}
      {panel === 'new-space' && <NewSpace onCreated={(id) => void load(id)} onClose={() => setPanel(null)} />}
      {panel === 'invite' && detail && <Invite spaceId={detail.space.id} onClose={() => setPanel(null)} />}
      {panel === 'new-channel' && detail && <NewChannel detail={detail} onClose={() => setPanel(null)} />}
      {panel === 'settings' && detail && <SpaceSettings detail={detail} user={user} onClose={() => setPanel(null)} />}
      {pins && channel && (
        <Pins channel={channel} onClose={() => setPins(false)} onOpen={(message) => { setPins(false); setThread(message.thread_id); setView('chat'); setJumpTo(message.id); }} />
      )}
      {alerting && shown && channel && (
        <Alerts channel={channel} detail={shown} direct={directId !== null} onChanged={() => (directId === null ? load(spaceId) : openDirect(directId))} onClose={() => setAlerting(false)} />
      )}
      {category && detail && <CategorySettings key={category.id} category={category} detail={detail} onClose={() => setEditingCategory(null)} />}
      {edited && detail && <ChannelSettings key={edited.id} channel={edited} detail={detail} onClose={() => setEditing(null)} />}
    </div>
    </Place>
  );
}
