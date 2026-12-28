import type { Sound } from '../../server/sounds.ts';

type Tone = { wave: OscillatorType | 'noise'; from: number; to?: number; at?: number; length: number; gain?: number };
const notes = (wave: OscillatorType, step: number, length: number, ...pitches: number[]): Tone[] =>
  pitches.map((from, i) => ({ wave, from, at: i * step, length }));

/** Todos os sons são gerados aqui, sem arquivo nenhum. */
const RECIPES: Record<Sound | 'enter' | 'leave' | 'ring' | 'message', Tone[]> = {
  sino: [{ wave: 'sine', from: 880, length: 1.4 }, { wave: 'sine', from: 2217, length: 0.8, gain: 0.35 }, { wave: 'sine', from: 3520, length: 0.4, gain: 0.2 }],
  tambor: [{ wave: 'sine', from: 170, to: 48, length: 0.35, gain: 1.6 }, { wave: 'noise', from: 900, length: 0.06 }, { wave: 'sine', from: 170, to: 48, at: 0.22, length: 0.4, gain: 1.6 }],
  cuica: [{ wave: 'triangle', from: 320, to: 760, length: 0.16 }, { wave: 'triangle', from: 760, to: 380, at: 0.2, length: 0.2 }, { wave: 'triangle', from: 340, to: 820, at: 0.44, length: 0.16 }],
  palmas: Array.from({ length: 9 }, (_, i): Tone => ({ wave: 'noise', from: 1300 + (i % 3) * 350, at: i * 0.13 + (i % 2) * 0.02, length: 0.07 })),
  grilo: Array.from({ length: 9 }, (_, i): Tone => ({ wave: 'sine', from: 4300, at: Math.floor(i / 3) * 0.45 + (i % 3) * 0.06, length: 0.045, gain: 0.5 })),
  corneta: [{ wave: 'sawtooth', from: 392, length: 0.18, gain: 0.4 }, { wave: 'sawtooth', from: 392, at: 0.22, length: 0.18, gain: 0.4 }, { wave: 'sawtooth', from: 523, at: 0.44, length: 0.6, gain: 0.4 }],
  vitoria: notes('triangle', 0.12, 0.35, 523, 659, 784, 1047),
  queda: [{ wave: 'triangle', from: 620, to: 90, length: 0.9 }],
  enter: notes('sine', 0.09, 0.14, 440, 660),
  leave: notes('sine', 0.09, 0.14, 660, 440),
  ring: notes('triangle', 0.16, 0.24, 587, 740, 880, 740),
  message: notes('sine', 0.07, 0.12, 784, 988),
};

let context: AudioContext | undefined;
export function play(name: keyof typeof RECIPES, volume = 0.22) {
  context ??= new AudioContext();
  const ctx = context;
  // Sem um clique antes, o navegador deixa o som suspenso.
  void ctx.resume().catch(() => {});
  for (const { wave, from, to = from, at = 0, length, gain = 1 } of RECIPES[name]) {
    const start = ctx.currentTime + at + 0.02;
    const level = ctx.createGain();
    level.gain.setValueAtTime(0, start);
    level.gain.linearRampToValueAtTime(volume * gain, start + 0.008);
    level.gain.exponentialRampToValueAtTime(0.0001, start + length);
    level.connect(ctx.destination);
    let source: OscillatorNode | AudioBufferSourceNode;
    if (wave === 'noise') {
      source = ctx.createBufferSource();
      source.buffer = ctx.createBuffer(1, Math.ceil(ctx.sampleRate * length), ctx.sampleRate);
      const data = source.buffer.getChannelData(0);
      for (let i = 0; i < data.length; i++) data[i] = Math.random() * 2 - 1;
      const filter = ctx.createBiquadFilter();
      filter.type = 'bandpass';
      filter.frequency.value = from;
      source.connect(filter).connect(level);
    } else {
      source = ctx.createOscillator();
      source.type = wave;
      source.frequency.setValueAtTime(from, start);
      source.frequency.exponentialRampToValueAtTime(to, start + length);
      source.connect(level);
    }
    source.start(start);
    source.stop(start + length);
  }
}
