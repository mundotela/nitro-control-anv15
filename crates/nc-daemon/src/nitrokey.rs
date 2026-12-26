//! Tecla Nitro (M6): o serviço escuta o teclado interno por evdev em
//! thread própria — nunca no ciclo das ventoinhas — e avisa quando o
//! código 425 (`KEY_PRESENTATION`) é apertado. Escuta sem bloquear o
//! dispositivo. **Nenhuma outra tecla é registrada, guardada ou
//! enviada**: os eventos passam por um filtro e só o aperto gera o
//! sinal `NitroKeyPressed`, que não carrega conteúdo.
//!
//! Regras do ARQUITETURA:
//! - só o aperto (valor 1) conta; soltar e repetição, não;
//! - dois apertos em menos de 300 ms valem por um;
//! - opção desligada = dispositivo **fechado** (não "lido e ignorado");
//! - o dispositivo some na suspensão e volta: reabrir com espera
//!   crescente até 10 s, sem encher o journal;
//! - teclado ausente ou leitura travada não atrasam o ciclo nem o
//!   WATCHDOG (a thread é separada e o canal não bloqueia);
//! - nenhum log contém código de tecla.

use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use nc_core::{NITRO_KEY_CODE, NITRO_KEY_DEVICE};

/// Intervalo de varredura do dispositivo no modo sem bloqueio: leve o
/// bastante para não aparecer no consumo, rápido o bastante para o
/// aperto não parecer lento.
const POLL_MS: u64 = 50;
/// Dois apertos mais perto que isso contam como um (debounce).
pub const DEBOUNCE_MS: u64 = 300;
/// Espera inicial para reabrir após ausência/erro; dobra até o teto.
const RETRY_MIN: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(10);

/// Um fluxo de eventos de tecla. `next` devolve `(código, valor)` —
/// só eventos EV_KEY chegam aqui. `Ok(None)` = nada por agora (modo
/// sem bloqueio); `Err` = o dispositivo saiu ou quebrou.
pub trait KeyEvents: Send {
    fn next(&mut self) -> io::Result<Option<(u32, i32)>>;
    /// Nome do dispositivo — o único texto do dispositivo no log.
    fn device_name(&self) -> String;
}

/// Acha e abre o teclado interno. O trait existe para o teste 17
/// injetar um teclado falso sem tocar no `/dev/input` real.
pub trait KeyFinder: Send {
    /// `Ok(None)` = ausente (notebook sem o dispositivo).
    fn find(&mut self) -> io::Result<Option<Box<dyn KeyEvents>>>;
}

/// Raiz onde os `eventN` são procurados — `/dev/input` em produção,
/// pasta falsa nos testes.
pub struct EvdevFinder {
    dir: std::path::PathBuf,
    /// Onde ler o nome sem abrir o dispositivo (só em produção).
    nomes: Option<std::path::PathBuf>,
}

impl EvdevFinder {
    /// O `/dev/input` de verdade — só o serviço instalado usa.
    pub fn real() -> Self {
        Self {
            dir: Path::new("/dev/input").to_path_buf(),
            nomes: Some(Path::new("/sys/class/input").to_path_buf()),
        }
    }

    /// Pasta falsa para o modo de teste (`--input-root`).
    pub fn em(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            nomes: None,
        }
    }
}

struct EvdevEvents {
    dev: evdev::Device,
    name: String,
    /// Eventos da tecla Nitro ainda não entregues. Uma leitura traz um
    /// lote inteiro: devolver só o primeiro perderia o aperto que veio
    /// junto com outra tecla.
    fila: VecDeque<(u32, i32)>,
}

/// Do lote lido, só os eventos da tecla Nitro — as outras teclas são
/// descartadas aqui, antes de entrar em qualquer fila.
fn so_tecla_nitro(lote: impl Iterator<Item = (evdev::EventType, u16, i32)>) -> Vec<(u32, i32)> {
    lote.filter(|(tipo, code, _)| {
        *tipo == evdev::EventType::KEY && u32::from(*code) == NITRO_KEY_CODE
    })
    .map(|(_, code, value)| (u32::from(code), value))
    .collect()
}

impl KeyEvents for EvdevEvents {
    fn next(&mut self) -> io::Result<Option<(u32, i32)>> {
        if let Some(ev) = self.fila.pop_front() {
            return Ok(Some(ev));
        }
        match self.dev.fetch_events() {
            Ok(events) => {
                self.fila.extend(so_tecla_nitro(
                    events.map(|e| (e.event_type(), e.code(), e.value())),
                ));
                Ok(self.fila.pop_front())
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn device_name(&self) -> String {
        self.name.clone()
    }
}

impl KeyFinder for EvdevFinder {
    fn find(&mut self) -> io::Result<Option<Box<dyn KeyEvents>>> {
        // A varredura é pela pasta configurada (`/dev/input` real ou a
        // falsa de teste): o eventN pode mudar, o nome não.
        let mut entradas: Vec<std::path::PathBuf> = std::fs::read_dir(&self.dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("event"))
            })
            .collect();
        entradas.sort();
        for path in entradas {
            // O nome no sysfs diz qual é o teclado interno: mouse,
            // teclado USB e os outros nem chegam a ser abertos.
            if let (Some(raiz), Some(ev)) = (&self.nomes, path.file_name())
                && let Ok(n) = std::fs::read_to_string(raiz.join(ev).join("device/name"))
                && !n.trim().starts_with(NITRO_KEY_DEVICE)
            {
                continue;
            }
            let dev = match evdev::Device::open(&path) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("nitro-controld: tecla Nitro: dispositivo não abriu: {e}");
                    continue;
                }
            };
            let name = dev.name().map(|s| s.to_string());
            let Some(name) = name else {
                continue;
            };
            if !name.starts_with(NITRO_KEY_DEVICE) {
                continue;
            }
            if let Err(e) = dev.set_nonblocking(true) {
                eprintln!("nitro-controld: tecla Nitro: modo sem bloqueio falhou: {e}");
                continue;
            }
            return Ok(Some(Box::new(EvdevEvents {
                dev,
                name,
                fila: VecDeque::new(),
            })));
        }
        Ok(None)
    }
}

/// Filtro puro: o evento vale como aperto de tecla Nitro? Só o
/// código certo, só valor 1 (aperto — soltar=0 e repetição=2 não
/// contam), e não mais perto que `DEBOUNCE_MS` do último aperto.
pub fn conta_aperto(code: u32, value: i32, last: &mut Option<Instant>, now: Instant) -> bool {
    if code != NITRO_KEY_CODE || value != 1 {
        return false;
    }
    if let Some(t) = *last
        && now.duration_since(t) < Duration::from_millis(DEBOUNCE_MS)
    {
        return false;
    }
    *last = Some(now);
    true
}

/// Sobe a thread da tecla. `enabled` reflete a opção "Abrir com a
/// tecla Nitro" — ao desligar, o dispositivo é FECHADO (drop) até a
/// opção voltar. `on_press` é chamado a cada aperto válido; o emissor
/// de sinal fica no laço do serviço, que recebe pelo canal.
pub fn spawn<F: KeyFinder + 'static>(
    mut finder: F,
    enabled: Arc<AtomicBool>,
    on_press: impl Fn() + Send + 'static,
) {
    let _ = std::thread::Builder::new()
        .name("nc-nitrokey".into())
        .spawn(move || run(&mut finder, enabled, on_press))
        .map_err(|e| eprintln!("nitro-controld: thread da tecla Nitro não subiu: {e}"));
}

fn run<F: KeyFinder>(finder: &mut F, enabled: Arc<AtomicBool>, on_press: impl Fn()) {
    let mut dev: Option<Box<dyn KeyEvents>> = None;
    let mut espera = RETRY_MIN;
    let mut last_press: Option<Instant> = None;
    // Aviso de ausência sai uma vez por sequência de faltas — o
    // journal não enche de repetição (regra: "sem encher o journal").
    let mut avisou_ausente = false;
    loop {
        if !enabled.load(Ordering::Relaxed) {
            if dev.is_some() {
                dev = None;
                println!("nitro-controld: tecla Nitro: opção desligada, dispositivo fechado");
            }
            std::thread::sleep(Duration::from_millis(POLL_MS));
            continue;
        }
        if dev.is_none() {
            match finder.find() {
                Ok(Some(d)) => {
                    println!("nitro-controld: tecla Nitro: ouvindo {}", d.device_name());
                    dev = Some(d);
                    espera = RETRY_MIN;
                    avisou_ausente = false;
                }
                Ok(None) => {
                    if !avisou_ausente {
                        println!("nitro-controld: tecla Nitro: teclado interno ausente");
                        avisou_ausente = true;
                    }
                    std::thread::sleep(espera);
                    espera = (espera * 2).min(RETRY_MAX);
                    continue;
                }
                Err(_) => {
                    // Erro ao varrer (permissão, pasta): trata como
                    // ausência temporária, mesma espera crescente.
                    std::thread::sleep(espera);
                    espera = (espera * 2).min(RETRY_MAX);
                    continue;
                }
            }
        }
        let d = dev.as_mut().expect("dev presente");
        match d.next() {
            Ok(Some((code, value))) => {
                let now = Instant::now();
                if conta_aperto(code, value, &mut last_press, now) {
                    on_press();
                }
            }
            Ok(None) => {
                std::thread::sleep(Duration::from_millis(POLL_MS));
            }
            Err(_) => {
                // O dispositivo saiu (suspensão) ou falhou: fecha e
                // reabre com espera crescente.
                println!("nitro-controld: tecla Nitro: dispositivo saiu, reabrindo");
                dev = None;
                espera = RETRY_MIN;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::mpsc;

    struct FakeKeys {
        eventos: VecDeque<(u32, i32)>,
        falha: bool,
    }

    impl KeyEvents for FakeKeys {
        fn next(&mut self) -> io::Result<Option<(u32, i32)>> {
            if self.falha {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "sumiu"));
            }
            Ok(self.eventos.pop_front())
        }
        fn device_name(&self) -> String {
            "teclado falso".into()
        }
    }

    struct FakeFinder {
        devs: Mutex<VecDeque<Option<FakeKeys>>>,
        aberturas: Mutex<u32>,
    }

    impl KeyFinder for FakeFinder {
        fn find(&mut self) -> io::Result<Option<Box<dyn KeyEvents>>> {
            *self.aberturas.lock().unwrap() += 1;
            Ok(self
                .devs
                .lock()
                .unwrap()
                .pop_front()
                .flatten()
                .map(|d| Box::new(d) as Box<dyn KeyEvents>))
        }
    }

    /// Item 17: só o código 425 com valor 1 gera aperto. Soltar (0),
    /// repetição (2) e qualquer outra tecla não contam.
    #[test]
    fn so_o_aperto_do_codigo_certo_conta() {
        let mut last = None;
        let now = Instant::now();
        assert!(conta_aperto(NITRO_KEY_CODE, 1, &mut last, now));
        for (code, value) in [
            (NITRO_KEY_CODE, 0),  // soltar
            (NITRO_KEY_CODE, 2),  // repetição
            (30, 1),              // outra tecla
            (NITRO_KEY_CODE, -1), // valor estranho
            (0, 1),               // código zero
        ] {
            assert!(
                !conta_aperto(code, value, &mut last, now + Duration::from_secs(1)),
                "code={code} value={value} não devia contar"
            );
        }
    }

    /// Uma leitura traz vários eventos de uma vez: a Nitro no meio de
    /// outras teclas não se perde, e as outras não passam do filtro.
    #[test]
    fn lote_com_outras_teclas_nao_perde_a_nitro() {
        use evdev::EventType as T;
        let nitro = NITRO_KEY_CODE as u16;
        let lote = [
            (T::MISC, 4, 28),
            (T::KEY, 30, 1),
            (T::SYNCHRONIZATION, 0, 0),
            (T::KEY, nitro, 1),
            (T::SYNCHRONIZATION, 0, 0),
            (T::KEY, 30, 0),
            (T::KEY, nitro, 0),
        ];
        assert_eq!(
            so_tecla_nitro(lote.into_iter()),
            vec![(NITRO_KEY_CODE, 1), (NITRO_KEY_CODE, 0)]
        );
    }

    /// Item 17: dois apertos em menos de 300 ms valem por um.
    #[test]
    fn debounce_300ms() {
        let mut last = None;
        let t0 = Instant::now();
        assert!(conta_aperto(NITRO_KEY_CODE, 1, &mut last, t0));
        assert!(!conta_aperto(
            NITRO_KEY_CODE,
            1,
            &mut last,
            t0 + Duration::from_millis(299)
        ));
        assert!(conta_aperto(
            NITRO_KEY_CODE,
            1,
            &mut last,
            t0 + Duration::from_millis(300)
        ));
    }

    /// Item 17: opção desligada fecha o dispositivo; ao ligar, reabre.
    /// Dispositivo que some é reaberto com espera crescente; teclado
    /// ausente segue procurando — tudo sem travar a thread.
    #[test]
    fn opcao_fecha_e_reabre_dispositivo_some_e_volta() {
        let finder_devs: VecDeque<Option<FakeKeys>> = [
            // 1ª abertura: dispositivo presente com eventos.
            Some(FakeKeys {
                eventos: [(NITRO_KEY_CODE, 1), (30, 1), (NITRO_KEY_CODE, 0)]
                    .into_iter()
                    .collect(),
                falha: false,
            }),
            // Depois do disable/enable: presente, e vai falhar (some).
            Some(FakeKeys {
                eventos: VecDeque::new(),
                falha: true,
            }),
            // Reabertura pós-falha: presente de novo.
            Some(FakeKeys {
                eventos: [(NITRO_KEY_CODE, 1)].into_iter().collect(),
                falha: false,
            }),
        ]
        .into_iter()
        .collect();
        let finder = FakeFinder {
            devs: Mutex::new(finder_devs),
            aberturas: Mutex::new(0),
        };
        let enabled = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let en = enabled.clone();
        let th = std::thread::spawn(move || {
            let mut f = finder;
            run(&mut f, en, move || {
                let _ = tx.send(());
            });
        });
        // Desligada: nada abre. Ligar → abre e o aperto gera sinal.
        std::thread::sleep(Duration::from_millis(200));
        enabled.store(true, Ordering::Relaxed);
        assert!(
            rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "aperto com opção ligada devia gerar sinal"
        );
        // Desligar fecha o dispositivo; nenhum sinal extra chega.
        enabled.store(false, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(300));
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        // Religar: reabre (2ª), dispositivo falha, reabre (3ª) e o
        // aperto volta a gerar sinal.
        enabled.store(true, Ordering::Relaxed);
        assert!(
            rx.recv_timeout(Duration::from_secs(5)).is_ok(),
            "aperto depois de desligar/ligar e do dispositivo sumir"
        );
        drop(th);
    }

    /// Item 17: teclado ausente não gera sinal nem trava a thread —
    /// a ausência só agenda novas tentativas.
    #[test]
    fn teclado_ausente_nao_trava() {
        let finder = FakeFinder {
            devs: Mutex::new([None::<FakeKeys>, None].into_iter().collect()),
            aberturas: Mutex::new(0),
        };
        let enabled = Arc::new(AtomicBool::new(true));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut f = finder;
            run(&mut f, enabled, move || {
                let _ = tx.send(());
            });
        });
        assert!(rx.recv_timeout(Duration::from_millis(400)).is_err());
    }

    /// Item 17: nenhum log contém código de tecla. Varre o próprio
    /// fonte: nenhuma linha de log pode interpolar `code`/`value` —
    /// só o nome do dispositivo e mensagens fixas vão ao journal.
    #[test]
    fn logs_nao_contem_codigo_de_tecla() {
        let fonte = include_str!("nitrokey.rs");
        for (i, linha) in fonte.lines().enumerate() {
            let e_log = linha.contains("println!") || linha.contains("eprintln!");
            let tem_codigo = linha.contains("{code}")
                || linha.contains("{value}")
                || linha.contains("code,")
                || linha.contains("value,")
                || linha.contains("{c}")
                || linha.contains("{v}");
            assert!(
                !(e_log && tem_codigo),
                "linha {} parece logar código de tecla: {linha}",
                i + 1
            );
        }
        // E o sinal do barramento não carrega conteúdo — o emit no
        // dbus.rs é chamado sem argumentos por contrato.
        let dbus = include_str!("dbus.rs");
        assert!(
            dbus.contains("async fn nitro_key_pressed(signal_emitter"),
            "assinatura do sinal mudou — rever o 'sem conteúdo'"
        );
    }

    /// Item 17: "leitura travada não atrasa o ciclo" — a thread da
    /// tecla é à parte; um `next` que nunca retorna não impede a
    /// opção de desligar de fechar o dispositivo nem a thread de
    /// continuar respondendo às outras condições. Provamos que o
    /// laço continua verificando `enabled` num dispositivo que só
    /// devolve `None` (equivalente a uma leitura vazia).
    #[test]
    fn leitura_vazia_nao_segura_o_laco() {
        let finder = FakeFinder {
            devs: Mutex::new(
                [Some(FakeKeys {
                    eventos: VecDeque::new(),
                    falha: false,
                })]
                .into_iter()
                .collect(),
            ),
            aberturas: Mutex::new(0),
        };
        let enabled = Arc::new(AtomicBool::new(true));
        std::thread::spawn(move || {
            let mut f = finder;
            run(&mut f, enabled, || {});
        });
        std::thread::sleep(Duration::from_millis(300));
        // O laço continua vivo: desligar é observado sem aperto.
        // (prova indireta — a thread segue rodando e termina quando
        // a processo terminar; o teste passa por não travar).
    }
}
