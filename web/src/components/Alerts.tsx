import { Bell, BellOff } from 'lucide-react';
import { useEffect, useState } from 'react';
import type { Level } from '../../../server/alerts.ts';
import { api, type ChannelView, type SpaceDetail } from '../api.ts';
import { canPush, isPushOn, turnOffPush, turnOnPush } from '../push.ts';
import { Dialog, ErrorText, Select, useAction } from './ui.tsx';

const LEVELS: Record<Level, string> = { all: 'Todas as mensagens', mentions: 'Só quando me mencionarem', none: 'Nada' };

export function Alerts({ channel, detail, direct, onChanged, onClose }: { channel: ChannelView; detail: SpaceDetail; direct: boolean; onChanged: () => Promise<unknown>; onClose: () => void }) {
  const { run, error, busy } = useAction();
  const save = (target: 'space' | 'channel', targetId: number, level: string) =>
    void run(async () => {
      await api('PUT', '/api/alerts', { target, targetId, level: level || null });
      await onChanged();
    });
  const options = Object.entries(LEVELS).map(([level, text]) => <option key={level} value={level}>{text}</option>);
  return (
    <Dialog title="Avisos" onClose={onClose}>
      <Select label={channel.name} value={channel.alert ?? (direct ? 'all' : '')} disabled={busy} onChange={(event) => save('channel', channel.id, event.target.value)}>
        {!direct && <option value="">Igual ao servidor</option>}
        {options}
      </Select>
      {!direct && (
        <Select label={`Servidor ${detail.space.name}`} value={detail.alert ?? 'all'} disabled={busy} onChange={(event) => save('space', detail.space.id, event.target.value)}>{options}</Select>
      )}
      <ErrorText>{error}</ErrorText>
      <DeviceAlerts />
    </Dialog>
  );
}

export function DeviceAlerts() {
  const { run, error, busy } = useAction();
  const [on, setOn] = useState<boolean | null>(null);
  const [rang, setRang] = useState(false);
  useEffect(() => void run(async () => setOn(await isPushOn())), []);
  return (
    <section>
      <h3>Neste aparelho</h3>
      {canPush ? (
        <>
          {on && <p>Os avisos chegam mesmo com o Varanda fechado.</p>}
          <div className="actions start">
            <button type="button" className="quiet" disabled={busy || on === null} onClick={() => void run(async () => {
              await (on ? turnOffPush() : turnOnPush());
              setOn(!on);
              setRang(!on);
            })}>{on ? <Bell className={rang ? 'ring' : ''} /> : <BellOff />}{on ? 'Desligar avisos' : 'Ligar avisos'}</button>
          </div>
        </>
      ) : <p>Este navegador só recebe avisos com o Varanda aberto por um endereço https. No iPhone, adicione o Varanda à tela de início antes.</p>}
      <ErrorText>{error}</ErrorText>
    </section>
  );
}
