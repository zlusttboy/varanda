import {
  ArrowLeft, Camera, CameraOff, HeadphoneOff, Headphones, Maximize, Mic, MicOff, Music, PhoneOff, ScreenShare, ScreenShareOff, Settings, Volume2,
} from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import type { VoiceState } from '../../../server/realtime.ts';
import { SOUNDS, type Sound } from '../../../server/sounds.ts';
import { P } from '../../../server/permissions.ts';
import type { ChannelView, Member, SpaceDetail, User } from '../api.ts';
import {
  allowSound, join, leave, playForAll, saveDevice, saveTalkKey, settings, setVolume, toggleCamera, toggleDeafen, toggleMute, toggleScreen, useCall, type VideoTile,
} from '../call.ts';
import { Avatar, Dialog, ErrorText, Select, useAction } from './ui.tsx';

export type Voices = Map<number, VoiceState>;
export const inCall = (voices: Voices, channelId: number, members: Member[]) => members.filter((member) => voices.get(member.id)?.channelId === channelId);

function Video({ tile, name }: { tile: VideoTile; name: string }) {
  const ref = useRef<HTMLVideoElement>(null);
  useEffect(() => {
    const video = ref.current!;
    tile.track.attach(video);
    return () => void tile.track.detach(video);
  }, [tile.track]);
  return <video ref={ref} className={tile.mine && !tile.screen ? 'mirrored' : ''} autoPlay playsInline muted aria-label={`${tile.screen ? 'Tela' : 'Câmera'} de ${name}`} />;
}

export function CallStage({ channel, detail, user, voices, direct, onBack }: {
  channel: ChannelView;
  detail: SpaceDetail;
  user: User;
  voices: Voices;
  direct: boolean;
  onBack: () => void;
}) {
  const { call } = useCall();
  const [open, setOpen] = useState<'sounds' | 'settings' | null>(null);
  const [volumeOf, setVolumeOf] = useState<Member | null>(null);
  const here = call?.channelId === channel.id ? call : null;
  const people = inCall(voices, channel.id, detail.members);
  const nameOf = (id: number) => detail.members.find((member) => member.id === id)?.display_name ?? 'Alguém';
  const screens = here?.tiles.filter((tile) => tile.screen) ?? [];
  return (
    <main className="chat stage">
      <header>
        <button type="button" className={direct ? 'icon' : 'icon mobile'} aria-label={direct ? 'Voltar para a conversa' : 'Voltar para os canais'} onClick={onBack}><ArrowLeft /></button>
        <Volume2 aria-hidden="true" />
        <h1>{channel.name}</h1>
        {here && here.status !== 'on' && <small role="status">{here.status === 'connecting' ? 'Conectando…' : 'Reconectando…'}</small>}
      </header>
      <div className="room">
        {screens.map((tile) => (
          <figure key={tile.key} className="screen">
            <Video tile={tile} name={nameOf(tile.userId)} />
            <figcaption>
              <span>Tela de {nameOf(tile.userId)}</span>
              <button type="button" className="icon" aria-label="Ver em tela cheia" title="Ver em tela cheia"
                onClick={(event) => void event.currentTarget.closest('figure')!.querySelector('video')!.requestFullscreen()}><Maximize /></button>
            </figcaption>
          </figure>
        ))}
        {people.length === 0 && !here && <div className="empty"><h2>Ninguém na chamada</h2></div>}
        <ul className="doors">
          {people.map((person) => {
            const voice = voices.get(person.id)!;
            const video = here?.tiles.find((tile) => tile.userId === person.id && !tile.screen);
            const speaking = here?.speaking.has(person.id) && !voice.muted;
            return (
              <li key={person.id} className={speaking ? 'speaking' : ''}>
                {video ? <Video tile={video} name={person.display_name} /> : <Avatar person={person} large />}
                <div>
                  {voice.deafened ? <HeadphoneOff aria-label="não está ouvindo" /> : voice.muted && <MicOff aria-label="microfone desligado" />}
                  <strong>{person.display_name}</strong>
                  {here && person.id !== user.id && (
                    <button type="button" className="icon" aria-label={`Volume de ${person.display_name}`} title="Volume" onClick={() => setVolumeOf(person)}><Volume2 /></button>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      </div>
      <div className="controls">
        {!here ? (
          channel.perms & P.CONNECT
            ? <button type="button" onClick={() => void join(channel.id, channel.name, detail.space.id)}>{call ? 'Trocar para esta chamada' : direct && people.length === 0 ? 'Ligar' : 'Entrar na chamada'}</button>
            : <p className="readonly">Você pode ver quem está aqui, mas não entrar.</p>
        ) : (
          <>
            {here.silent && <button type="button" className="quiet" onClick={() => void allowSound()}>Ligar o som</button>}
            {here.speak && (
              <Control on={!here.muted && !here.deafened} label="Microfone" icons={[Mic, MicOff]} onClick={() => void toggleMute()} />
            )}
            <Control on={!here.deafened} label="Som da chamada" icons={[Headphones, HeadphoneOff]} onClick={() => void toggleDeafen()} />
            {here.speak && (
              <>
                <Control on={here.camera} label="Câmera" icons={[Camera, CameraOff]} onClick={() => void toggleCamera()} />
                {'getDisplayMedia' in (navigator.mediaDevices ?? {}) && <Control on={here.screen} label="Mostrar a tela" icons={[ScreenShare, ScreenShareOff]} onClick={() => void toggleScreen()} />}
                <button type="button" className="quiet round" aria-label="Painel de sons" title="Painel de sons" onClick={() => setOpen('sounds')}><Music /></button>
              </>
            )}
            <button type="button" className="quiet round" aria-label="Ajustes de voz" title="Ajustes de voz" onClick={() => setOpen('settings')}><Settings /></button>
            <button type="button" onClick={() => void leave()}><PhoneOff />Sair</button>
          </>
        )}
      </div>
      {open === 'sounds' && <SoundPanel onClose={() => setOpen(null)} />}
      {open === 'settings' && <VoiceSettings onClose={() => setOpen(null)} />}
      {volumeOf && <Volume person={volumeOf} onClose={() => setVolumeOf(null)} />}
    </main>
  );
}

function Control({ on, label, icons: [On, Off], onClick }: { on: boolean; label: string; icons: [typeof Mic, typeof Mic]; onClick: () => void }) {
  return (
    <button type="button" className={on ? 'quiet round' : 'quiet round off'} aria-label={label} aria-pressed={on} title={`${label}: ${on ? 'ligado' : 'desligado'}`} onClick={onClick}>
      {on ? <On /> : <Off />}
    </button>
  );
}

/** Fica na coluna de canais enquanto a pessoa navega por outras telas. */
export function CallBar({ onOpen }: { onOpen: (channelId: number) => void }) {
  const { call } = useCall();
  if (!call) return null;
  return (
    <div className="callbar">
      <button type="button" className="row" onClick={() => onOpen(call.channelId)}><Volume2 /><span>{call.title}</span></button>
      {call.speak && <Control on={!call.muted && !call.deafened} label="Microfone" icons={[Mic, MicOff]} onClick={() => void toggleMute()} />}
      <button type="button" className="quiet round" aria-label="Sair da chamada" title="Sair da chamada" onClick={() => void leave()}><PhoneOff /></button>
    </div>
  );
}

const SOUND_NAMES: Record<Sound, string> = {
  sino: 'Sino', tambor: 'Tambor', cuica: 'Cuíca', palmas: 'Palmas', grilo: 'Grilo', corneta: 'Corneta', vitoria: 'Vitória', queda: 'Queda',
};
function SoundPanel({ onClose }: { onClose: () => void }) {
  return (
    <Dialog title="Painel de sons" onClose={onClose}>
      <div className="pair">
        {SOUNDS.map((sound) => <button key={sound} type="button" className="quiet" onClick={() => playForAll(sound)}>{SOUND_NAMES[sound]}</button>)}
      </div>
    </Dialog>
  );
}

function Volume({ person, onClose }: { person: Member; onClose: () => void }) {
  const [volume, set] = useState(settings.volume(person.id));
  return (
    <Dialog title={`Volume de ${person.display_name}`} onClose={onClose}>
      <div className="field">
        <label htmlFor="volume">{volume}%</label>
        <input id="volume" type="range" min={0} max={100} step={5} value={volume} data-autofocus
          onChange={(event) => { const next = Number(event.target.value); set(next); setVolume(person.id, next); }} />
        <small>Só muda para você.</small>
      </div>
    </Dialog>
  );
}

function VoiceSettings({ onClose }: { onClose: () => void }) {
  const [devices, setDevices] = useState<MediaDeviceInfo[]>([]);
  const [talkKey, setTalkKey] = useState(settings.talkKey);
  const [waiting, setWaiting] = useState(false);
  const { run, error } = useAction();
  useEffect(() => void run(async () => setDevices(await navigator.mediaDevices.enumerateDevices())), []);
  const pick = (kind: 'audioinput' | 'audiooutput' | 'videoinput', label: string, value: string) => {
    const options = devices.filter((device) => device.kind === kind && device.deviceId && device.deviceId !== 'default');
    return options.length > 0 && (
      <Select label={label} defaultValue={value} onChange={(event) => void run(() => saveDevice(kind, event.target.value))}>
        <option value="">Padrão do aparelho</option>
        {options.map((device, i) => <option key={device.deviceId} value={device.deviceId}>{device.label || `${label} ${i + 1}`}</option>)}
      </Select>
    );
  };
  const saveKey = (code: string) => { setTalkKey(code); setWaiting(false); void run(() => saveTalkKey(code)); };
  return (
    <Dialog title="Ajustes de voz" onClose={onClose}>
      {pick('audioinput', 'Microfone', settings.mic)}
      {pick('audiooutput', 'Saída de som', settings.output)}
      {pick('videoinput', 'Câmera', settings.camera)}
      <section>
        <h3>Apertar para falar</h3>
        <p>{talkKey ? `O microfone abre enquanto você segura ${talkKey}, com o Varanda em primeiro plano.` : 'O microfone fica aberto a chamada toda.'}</p>
        <div className="actions">
          {talkKey && <button type="button" className="quiet" onClick={() => saveKey('')}>Deixar sempre aberto</button>}
          <button type="button" className="quiet" onClick={() => setWaiting(true)} onBlur={() => setWaiting(false)} onKeyDown={(event) => {
            if (!waiting || event.key === 'Tab') return;
            event.preventDefault();
            event.stopPropagation();
            if (event.key === 'Escape') setWaiting(false);
            else saveKey(event.code);
          }}>{waiting ? 'Aperte a tecla' : 'Escolher tecla'}</button>
        </div>
      </section>
      <ErrorText>{error}</ErrorText>
    </Dialog>
  );
}
