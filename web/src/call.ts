import type { Participant, RemoteParticipant, RemoteTrack, Room, Track } from 'livekit-client';
import { useSyncExternalStore } from 'react';
import type { VoiceState } from '../../server/realtime.ts';
import type { Sound } from '../../server/sounds.ts';
import { api } from './api.ts';
import { onLive, sendLive } from './live.ts';
import { play } from './sound.ts';

export type VideoTile = { key: string; userId: number; track: Track; screen: boolean; mine: boolean };
export type Call = VoiceState & {
  title: string;
  spaceId: number;
  status: 'connecting' | 'on' | 'reconnecting';
  /** Pode falar e transmitir; senão, só ouve. */
  speak: boolean;
  speaking: Set<number>;
  tiles: VideoTile[];
  /** O navegador bloqueou o som até a pessoa clicar em algo. */
  silent: boolean;
};
type State = { call: Call | null; notice: string };

let state: State = { call: null, notice: '' };
let room: Room | null = null;
let turn = 0;
let holding = false;
const listeners = new Set<() => void>();
const speakers = new Set<HTMLMediaElement>();

const emit = (next: State) => {
  state = next;
  for (const listener of listeners) listener();
};
const setNotice = (notice: string) => emit({ ...state, notice });
export const clearNotice = () => setNotice('');
export function useCall(): State {
  return useSyncExternalStore((listener) => { listeners.add(listener); return () => void listeners.delete(listener); }, () => state);
}

const read = (key: string) => localStorage.getItem(key) ?? '';
export const settings = {
  get mic() { return read('microfone'); },
  get output() { return read('saida'); },
  get camera() { return read('camera'); },
  /** Código da tecla de apertar para falar; vazio deixa o microfone sempre aberto. */
  get talkKey() { return read('tecla-falar'); },
  volume: (userId: number) => Number(localStorage.getItem(`volume-${userId}`) ?? 100),
};

function update(change: Partial<Call>, tell = false) {
  if (!state.call) return;
  emit({ ...state, call: { ...state.call, ...change } });
  if (tell) report();
}
function report() {
  const { call } = state;
  if (!call || call.status === 'connecting') return;
  const { channelId, muted, deafened, camera, screen } = call;
  sendLive({ type: 'voice', state: { channelId, muted, deafened, camera, screen } });
}
onLive((event) => {
  // Conexão nova com o Varanda: conta de novo em que chamada a pessoa está.
  if (event.type === 'ready') report();
  if (event.type === 'call.lost' && state.call) void leave('Seu acesso a esta chamada mudou.');
  if (event.type === 'sound' && state.call && !state.call.deafened) play(event.sound);
});

const mediaError = (cause: unknown, what: string) => {
  const name = (cause as Error).name;
  if (name === 'NotAllowedError') return `O navegador não liberou ${what}. Permita nas configurações do site e tente de novo.`;
  if (name === 'NotFoundError') return `Nenhum aparelho encontrado para ${what}.`;
  if (name === 'NotReadableError') return `Outro programa está usando ${what}.`;
  return `Não deu para ligar ${what}.`;
};

/** Lê da sala o que está sendo transmitido, em vez de guardar uma segunda versão. */
function sync() {
  if (!room) return;
  const tiles: VideoTile[] = [];
  const add = (person: Participant, mine: boolean) => {
    for (const item of person.videoTrackPublications.values()) {
      if (item.track && !item.isMuted) tiles.push({ key: `${person.identity}-${item.source}`, userId: Number(person.identity), track: item.track, screen: item.source === 'screen_share', mine });
    }
  };
  add(room.localParticipant, true);
  for (const person of room.remoteParticipants.values()) add(person, false);
  const camera = room.localParticipant.isCameraEnabled;
  const screen = room.localParticipant.isScreenShareEnabled;
  const changed = camera !== state.call?.camera || screen !== state.call?.screen;
  update({ tiles, camera, screen }, changed);
}

async function applyMic() {
  const { call } = state;
  if (!room || !call?.speak) return;
  const open = !call.deafened && (settings.talkKey ? holding && !call.muted : !call.muted);
  try {
    await room.localParticipant.setMicrophoneEnabled(open);
  } catch (cause) {
    setNotice(mediaError(cause, 'o microfone'));
    update({ muted: true }, true);
  }
}

function applyVolume(person: RemoteParticipant) {
  person.setVolume(settings.volume(Number(person.identity)) / 100);
}
export function setVolume(userId: number, volume: number) {
  localStorage.setItem(`volume-${userId}`, String(volume));
  const person = room?.remoteParticipants.get(String(userId));
  if (person) applyVolume(person);
}

export async function join(channelId: number, title: string, spaceId: number) {
  await leave();
  const mine = ++turn;
  emit({ notice: '', call: {
    channelId, title, spaceId, status: 'connecting', speak: true, muted: false, deafened: false, camera: false, screen: false, speaking: new Set(), tiles: [], silent: false,
  } });
  try {
    const [pass, { Room, RoomEvent, DisconnectReason }] = await Promise.all([
      api<{ url: string; token: string; speak: boolean }>('POST', `/api/channels/${channelId}/call`),
      import('livekit-client'),
    ]);
    if (mine !== turn) return;
    const next = new Room({
      adaptiveStream: true,
      dynacast: true,
      audioCaptureDefaults: { deviceId: settings.mic || undefined, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
      videoCaptureDefaults: { deviceId: settings.camera || undefined },
      audioOutput: { deviceId: settings.output || undefined },
    });
    room = next;
    next
      .on(RoomEvent.TrackSubscribed, (track: RemoteTrack, _, person) => {
        if (track.kind === 'audio') {
          const speaker = track.attach();
          speaker.muted = state.call?.deafened ?? false;
          speakers.add(speaker);
          document.body.append(speaker);
          applyVolume(person);
        }
        sync();
      })
      .on(RoomEvent.TrackUnsubscribed, (track: RemoteTrack) => {
        for (const element of track.detach()) if (speakers.delete(element)) element.remove();
        sync();
      })
      .on(RoomEvent.TrackMuted, sync).on(RoomEvent.TrackUnmuted, sync)
      .on(RoomEvent.LocalTrackPublished, sync).on(RoomEvent.LocalTrackUnpublished, sync)
      .on(RoomEvent.ActiveSpeakersChanged, (people) => update({ speaking: new Set(people.map((person) => Number(person.identity))) }))
      .on(RoomEvent.ParticipantConnected, () => play('enter', 0.12))
      .on(RoomEvent.ParticipantDisconnected, () => play('leave', 0.12))
      .on(RoomEvent.AudioPlaybackStatusChanged, () => update({ silent: !next.canPlaybackAudio }))
      .on(RoomEvent.Reconnecting, () => update({ status: 'reconnecting' }))
      .on(RoomEvent.Reconnected, () => { update({ status: 'on' }); sync(); })
      .on(RoomEvent.Disconnected, (reason) => {
        // Falha ao entrar é tratada no catch abaixo, com a explicação certa.
        if (room !== next || state.call?.status === 'connecting') return;
        void leave(reason === DisconnectReason.DUPLICATE_IDENTITY ? 'Você entrou na chamada por outro aparelho.' : 'A chamada foi encerrada. Entre de novo se quiser voltar.');
      });
    await next.connect(pass.url, pass.token);
    if (mine !== turn) return void next.disconnect();
    update({ status: 'on', speak: pass.speak, muted: !pass.speak, silent: !next.canPlaybackAudio }, true);
    play('enter', 0.12);
    await applyMic();
  } catch (cause) {
    if (mine !== turn) return;
    const connected = room !== null;
    await leave(connected ? 'Não deu para conectar ao servidor de chamadas. Confira se o LiveKit está ligado.' : (cause as Error).message);
  }
}

export async function leave(notice = '') {
  turn++;
  const old = room;
  room = null;
  holding = false;
  for (const element of speakers) element.remove();
  speakers.clear();
  if (state.call) {
    if (state.call.status !== 'connecting') play('leave', 0.12);
    sendLive({ type: 'voice', state: null });
  }
  if (state.call || notice) emit({ call: null, notice });
  await old?.disconnect();
}

export async function toggleMute() {
  const { call } = state;
  if (!call) return;
  // Voltar a falar também volta a ouvir.
  const muted = call.deafened ? false : !call.muted;
  setDeafened(false);
  update({ muted, deafened: false }, true);
  await applyMic();
}
function setDeafened(on: boolean) {
  for (const element of speakers) element.muted = on;
}
export async function toggleDeafen() {
  const { call } = state;
  if (!call) return;
  setDeafened(!call.deafened);
  update({ deafened: !call.deafened }, true);
  await applyMic();
}
async function toggle(what: string, action: (person: Room['localParticipant']) => Promise<unknown>) {
  if (!room) return;
  setNotice('');
  try {
    await action(room.localParticipant);
  } catch (cause) {
    // Fechar a janela de escolha da tela não é erro.
    if (what !== 'a tela' || (cause as Error).name !== 'NotAllowedError') setNotice(mediaError(cause, what));
  }
  sync();
}
export const toggleCamera = () => toggle('a câmera', (me) => me.setCameraEnabled(!me.isCameraEnabled));
export const toggleScreen = () => toggle('a tela', (me) => me.setScreenShareEnabled(!me.isScreenShareEnabled, { audio: true, systemAudio: 'include' }));
export const allowSound = () => room?.startAudio();
export const playForAll = (sound: Sound) => sendLive({ type: 'sound', sound });

export async function saveDevice(kind: 'audioinput' | 'audiooutput' | 'videoinput', deviceId: string) {
  localStorage.setItem({ audioinput: 'microfone', audiooutput: 'saida', videoinput: 'camera' }[kind], deviceId);
  await room?.switchActiveDevice(kind, deviceId || 'default');
}
export async function saveTalkKey(code: string) {
  localStorage.setItem('tecla-falar', code);
  await applyMic();
}

// shortcut: só funciona com o Varanda em foco, limite do navegador; um app de computador resolveria.
const hold = (down: boolean) => (event: KeyboardEvent) => {
  if (!state.call || !settings.talkKey || event.code !== settings.talkKey || event.repeat) return;
  const typing = event.key.length === 1 && (event.target as HTMLElement).matches('input, textarea, select');
  if (down && typing) return;
  holding = down;
  void applyMic();
};
addEventListener('keydown', hold(true));
addEventListener('keyup', hold(false));
addEventListener('blur', () => { if (holding) { holding = false; void applyMic(); } });
