//! Mensagens de voz na janela: gravar, mandar e tocar.

use std::sync::Arc;

use super::*;
use crate::memo::{self, LONGEST, Player, Recorder};

const BEAT: Duration = Duration::from_millis(50);
/// Barras que a gravação mostra.
const SHOWN: usize = 48;

#[derive(Default)]
pub(super) struct Memo {
    recorder: Option<Recorder>,
    /// Só a última gravação pedida vale.
    takes: u64,
    player: Option<Player>,
    /// Só o último pedido de tocar vale.
    plays: u64,
    file: String,
    sounds: Arc<Vec<i16>>,
    share: f32,
}

impl Mesinha {
    // Gravar

    pub(super) fn record(&self, side: bool) {
        let (key, take, wanted, tuning) = {
            let mut memo = self.memo.borrow_mut();
            // O que estava tocando entraria na gravação.
            memo.player = None;
            memo.takes += 1;
            let settings = self.settings.borrow();
            (self.state.borrow().key(side), memo.takes, settings.gadgets.microphone.clone(), settings.tuning.clone())
        };
        self.show_memo();
        self.warn(side, "");
        let this = self.clone();
        self.spawn(async move {
            let opened = this.run(async move { heavy(move || Recorder::start(&wanted, &tuning)).await? }).await;
            // A pessoa pode ter mudado de canal enquanto o microfone abria.
            if this.memo.borrow().takes != take || this.state.borrow().key(side) != key {
                return;
            }
            match opened {
                Ok(recorder) => {
                    this.memo.borrow_mut().recorder = Some(recorder);
                    this.lists.levels.set_vec(vec![0; SHOWN]);
                    this.home(|home| {
                        home.set_recording_side(side);
                        home.set_recording(true);
                    });
                    this.follow_take(take);
                }
                Err(problem) => this.warn(side, &problem),
            }
        });
    }

    fn follow_take(&self, take: u64) {
        let (seconds, level) = {
            let memo = self.memo.borrow();
            let Some(recorder) = memo.recorder.as_ref().filter(|_| memo.takes == take) else { return };
            (recorder.seconds(), recorder.level())
        };
        self.lists.levels.remove(0);
        self.lists.levels.push(level);
        self.home(|home| home.set_recorded(if seconds >= LONGEST { "5:00, o limite".into() } else { memo::clock(seconds).into() }));
        let this = self.clone();
        Timer::single_shot(BEAT, move || this.follow_take(take));
    }

    /// Termina a gravação e a manda, ou joga fora.
    pub(super) fn stop_recording(&self, send: bool) {
        let recorder = {
            let mut memo = self.memo.borrow_mut();
            memo.takes += 1;
            memo.recorder.take()
        };
        let Some(recorder) = recorder else { return };
        let mut side = false;
        self.home(|home| {
            side = home.get_recording_side();
            home.set_recording(false);
        });
        if !send {
            return;
        }
        let Some(data) = recorder.finish() else { return self.warn(side, "A gravação ficou curta demais.") };
        self.add_file(side, Attachment::spoken(data));
        self.send(side, "");
    }

    /// A conversa vai fechar: a gravação dela não tem mais para onde ir.
    pub(super) fn drop_recording(&self, side: bool) {
        let mut here = false;
        self.home(|home| here = home.get_recording() && home.get_recording_side() == side);
        if here {
            self.stop_recording(false);
        }
    }

    // Tocar

    /// `share` é de onde começar, de 0 a 1. Negativo, toca ou para.
    pub(super) fn play_memo(&self, file: &str, share: f32) {
        let (play, from, ready) = {
            let mut memo = self.memo.borrow_mut();
            memo.plays += 1;
            let playing = memo.player.take();
            if let Some(player) = &playing {
                memo.share = player.share();
            }
            let same = memo.file == file;
            if same && share < 0.0 && playing.is_some() {
                drop(memo);
                return self.show_memo();
            }
            if !same {
                (memo.file, memo.sounds, memo.share) = (file.to_owned(), Arc::default(), 0.0);
            }
            if share >= 0.0 {
                memo.share = share.min(1.0);
            }
            (memo.plays, memo.share, memo.sounds.clone())
        };
        self.show_memo();
        let (this, api, wanted) = (self.clone(), self.api.clone(), self.settings.borrow().gadgets.speaker.clone());
        let path = format!("/api/files/{file}");
        self.spawn(async move {
            let opened = this.run(async move {
                let sounds = if ready.is_empty() {
                    let data = api.download(&path).await?;
                    Arc::new(heavy(move || memo::sounds(&data)).await?.ok_or("Este áudio não toca aqui. Baixe para ouvir em outro programa.")?)
                } else {
                    ready
                };
                let kept = sounds.clone();
                let player = heavy(move || Player::start(&wanted, &sounds, from)).await??;
                Ok((player, kept))
            });
            let opened = opened.await;
            if this.memo.borrow().plays != play {
                return;
            }
            match opened {
                Ok((player, sounds)) => {
                    {
                        let mut memo = this.memo.borrow_mut();
                        (memo.player, memo.sounds) = (Some(player), sounds);
                    }
                    this.follow_memo(play);
                }
                Err(problem) => this.tell(&problem),
            }
        });
    }

    /// O áudio que está tocando segue para a saída nova, do ponto em que estava.
    pub(super) fn move_memo(&self) {
        let playing = {
            let memo = self.memo.borrow();
            memo.player.as_ref().map(|player| (memo.file.clone(), player.share()))
        };
        if let Some((file, share)) = playing {
            self.play_memo(&file, share);
        }
    }

    fn follow_memo(&self, play: u64) {
        {
            let mut memo = self.memo.borrow_mut();
            let Some(share) = memo.player.as_ref().map(Player::share).filter(|_| memo.plays == play) else { return };
            memo.share = share;
            if share >= 1.0 {
                (memo.player, memo.share) = (None, 0.0);
            }
        }
        self.show_memo();
        let this = self.clone();
        Timer::single_shot(BEAT, move || this.follow_memo(play));
    }

    fn show_memo(&self) {
        let memo = self.memo.borrow();
        self.home(|home| {
            home.set_memo(memo.file.as_str().into());
            home.set_memo_share(memo.share);
            home.set_memo_on(memo.player.is_some());
        });
    }

    /// Ao sair da conta: nada grava nem toca.
    pub(super) fn hush_memos(&self) {
        let (takes, plays) = {
            let memo = self.memo.borrow();
            (memo.takes + 1, memo.plays + 1)
        };
        *self.memo.borrow_mut() = Memo { takes, plays, ..Memo::default() };
        self.home(|home| home.set_recording(false));
        self.show_memo();
    }
}
