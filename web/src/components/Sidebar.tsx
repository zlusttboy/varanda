import { Check, ChevronsUpDown, Hash, LogOut, Megaphone, MessageCircle, MicOff, Phone, Plus, Settings, UserPlus, Users, Volume2 } from 'lucide-react';
import { useRef } from 'react';
import { P } from '../../../server/permissions.ts';
import type { Direct } from '../../../server/people.ts';
import type { Category, ChannelView, SpaceDetail, SpaceSummary, User } from '../api.ts';
import { useCall } from '../call.ts';
import { CallBar, inCall, type Voices } from './Call.tsx';
import { directTitle } from './People.tsx';
import { presenceText } from './Profile.tsx';
import { Avatar, SpaceIcon } from './ui.tsx';

const ICONS = { text: Hash, news: Megaphone, voice: Volume2 };
const KINDS = { text: 'canal de texto', news: 'canal de avisos', voice: 'canal de voz' };
export type Panel = 'new-space' | 'invite' | 'settings' | 'new-channel' | 'friends' | 'new-group' | 'profile';

const mentionLabel = (count: number) => (count === 1 ? '1 menção' : `${count} menções`);

export function Sidebar(props: {
  user: User;
  spaces: SpaceSummary[];
  detail: SpaceDetail | null;
  directs: Direct[];
  /** null quando a pessoa está em um servidor; 0 quando ainda não escolheu a conversa. */
  directId: number | null;
  onDirect: (id: number) => void;
  onEditGroup: (direct: Direct) => void;
  voices: Voices;
  onOpenCall: (channelId: number) => void;
  channelId: number | null;
  onSpace: (id: number) => void;
  onChannel: (id: number) => void;
  onEditChannel: (channel: ChannelView) => void;
  onEditCategory: (category: Category) => void;
  onOpen: (panel: Panel) => void;
  onSignOut: () => void;
}) {
  const { call } = useCall();
  const inDirect = props.directId !== null;
  const detail = inDirect ? null : props.detail;
  const directUnread = props.directs.some((direct) => direct.unread);
  const elsewhere = props.spaces.filter((space) => space.id !== detail?.space.id);
  const calls = elsewhere.reduce((sum, space) => sum + space.mentions, 0);
  const menu = useRef<HTMLDetailsElement>(null);
  const may = (perm: number) => Boolean(detail && detail.perms & perm);
  const choose = (action: () => void) => () => {
    menu.current?.removeAttribute('open');
    action();
  };

  const list = (categoryId: number | null) => (
    <ul>
      {detail!.channels.filter((channel) => channel.category_id === categoryId).map((channel) => {
        const Icon = ICONS[channel.kind];
        return (
          <li key={channel.id} className={channel.unread ? 'channel unread' : 'channel'}>
            <button
              type="button"
              className="row"
              aria-current={channel.id === props.channelId ? 'page' : undefined}
              onClick={() => props.onChannel(channel.id)}
            >
              <Icon aria-label={KINDS[channel.kind]} />
              <span>{channel.name}</span>
              {channel.unread && <span className="sr-only">, mensagens novas</span>}
              {channel.mentions > 0 && <small className="news">{mentionLabel(channel.mentions)}</small>}
            </button>
            {may(P.MANAGE_CHANNELS | P.MANAGE_ROLES) && (
              <button type="button" className="icon" aria-label={`Configurar ${channel.name}`} onClick={() => props.onEditChannel(channel)}>
                <Settings />
              </button>
            )}
            {channel.kind === 'voice' && inCall(props.voices, channel.id, detail!.members).length > 0 && (
              <ul className="callers" aria-label={`Na chamada em ${channel.name}`}>
                {inCall(props.voices, channel.id, detail!.members).map((member) => (
                  <li key={member.id}><Avatar person={member} /><span>{member.display_name}</span>{props.voices.get(member.id)!.muted && <MicOff aria-label="microfone desligado" />}
                    {call?.channelId === channel.id && call.speaking.has(member.id) && !props.voices.get(member.id)!.muted && <span className="bars" role="img" aria-label="falando"><i /><i /><i /></span>}</li>
                ))}
              </ul>
            )}
          </li>
        );
      })}
    </ul>
  );

  return (
    <nav className="sidebar" aria-label="Servidores e canais">
      <details
        ref={menu}
        className="switcher"
        onKeyDown={(event) => {
          if (event.key !== 'Escape' || !menu.current?.open) return;
          menu.current.removeAttribute('open');
          menu.current.querySelector('summary')?.focus();
        }}
        onBlur={(event) => {
          if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) event.currentTarget.removeAttribute('open');
        }}
      >
        <summary>
          {detail && <SpaceIcon space={detail.space} size={40} />}
          {inDirect && <MessageCircle aria-hidden="true" />}
          <strong>{inDirect ? 'Conversas' : (detail?.space.name ?? 'Escolher servidor')}</strong>
          {directUnread && !inDirect ? <span className="news">Conversa nova</span>
            : calls > 0 ? <span className="news">{mentionLabel(calls)}</span>
            : elsewhere.some((space) => space.unread) && <span className="news">Novas</span>}
          <ChevronsUpDown aria-hidden="true" />
        </summary>
        <div className="menu">
          <button type="button" className={directUnread ? 'row unread' : 'row'} aria-current={inDirect || undefined} onClick={choose(() => props.onDirect(0))}>
            <MessageCircle /><span>Conversas</span>
            {inDirect ? <Check aria-hidden="true" /> : directUnread && <small>novas</small>}
          </button>
          {props.spaces.map((space) => (
            <button key={space.id} type="button" className={space.id !== detail?.space.id && (space.unread || space.mentions) ? 'row unread' : 'row'} aria-current={space.id === detail?.space.id || undefined}
              onClick={choose(() => props.onSpace(space.id))}>
              <SpaceIcon space={space} size={28} />
              <span>{space.name}</span>
              {space.id === detail?.space.id ? <Check aria-hidden="true" />
                : space.mentions > 0 ? <small>{mentionLabel(space.mentions)}</small> : space.unread && <small>novas</small>}
            </button>
          ))}
          <button type="button" className="row" onClick={choose(() => props.onOpen('new-space'))}><Plus /><span>Criar servidor</span></button>
        </div>
      </details>

      {inDirect && (
        <>
          <div className="tools">
            <button type="button" className="quiet" onClick={() => props.onOpen('friends')}><Users />Amigos</button>
            <button type="button" className="quiet" onClick={() => props.onOpen('new-group')}><Plus />Grupo</button>
          </div>
          <ul className="channels">
            {props.directs.map((direct) => {
              const title = directTitle(direct, props.user.id);
              const other = direct.members.find((member) => member.id !== props.user.id);
              return (
                <li key={direct.id} className={direct.unread ? 'channel unread' : 'channel'}>
                  <button type="button" className="row" aria-current={direct.id === props.directId ? 'page' : undefined} onClick={() => props.onDirect(direct.id)}>
                    {direct.group || !other ? <Users aria-label="grupo" /> : <Avatar person={other} />}
                    <span>{title}</span>
                    {[...props.voices.values()].some((voice) => voice.channelId === direct.channel_id) && <Phone aria-label="em chamada" />}
                    {direct.unread && <small>nova</small>}
                  </button>
                  {direct.group && (
                    <button type="button" className="icon" aria-label={`Configurar ${title}`} onClick={() => props.onEditGroup(direct)}><Settings /></button>
                  )}
                </li>
              );
            })}
          </ul>
        </>
      )}
      {detail && (
        <>
          <div className="tools">
            {may(P.INVITE) && <button type="button" className="quiet" onClick={() => props.onOpen('invite')}><UserPlus />Convidar</button>}
            <button type="button" className="quiet" onClick={() => props.onOpen('settings')}><Settings />Servidor</button>
          </div>
          <div className="channels">
            {list(null)}
            {detail.categories.map((category) => (
              <section key={category.id}>
                <header>
                  <h2>{category.name}</h2>
                  {may(P.MANAGE_CHANNELS) && <button type="button" className="icon" aria-label={`Configurar ${category.name}`} onClick={() => props.onEditCategory(category)}><Settings /></button>}
                </header>
                {list(category.id)}
              </section>
            ))}
            {may(P.MANAGE_CHANNELS) && (
              <button type="button" className="row" onClick={() => props.onOpen('new-channel')}><Plus /><span>Criar canal</span></button>
            )}
          </div>
        </>
      )}

      <CallBar onOpen={props.onOpenCall} />
      <footer>
        <button type="button" className="row" aria-label={`Seu perfil, ${props.user.display_name}`} onClick={() => props.onOpen('profile')}>
          <Avatar person={props.user} />
          <span className="who"><strong>{props.user.display_name}</strong><small>{presenceText(props.user, props.user.mode) || props.user.username}</small></span>
        </button>
        <button type="button" className="icon" aria-label="Sair da conta" onClick={props.onSignOut}><LogOut /></button>
      </footer>
    </nav>
  );
}
