//! O laço com coletor de nuvem e triador falsos, banco e pastas fictícios.

#![allow(clippy::unwrap_used)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rusqlite::Connection;
use sbf_worker::config::{Config, ConfigDaTriagem, PastaVigiada};
use sbf_worker::estado::{EstadoDoWorker, agora};
use sbf_worker::laco::{
    Analista, ArquivoNovo, ColetorDeGmail, ColetorDeMensageiros, ColetorDeNuvem, ColetorDePluggy,
    ColetorDeTelegram, Dados, Indexador, LeitorDeImagens, PassadaDePadroes, ReconhecedorDePastas,
    ResumoDaNuvem, ResumoDaPassada, ResumoDaPluggy, ResumoDaTriagem, ResumoDeMensageiros,
    ResumoDoGmail, ResumoDoIndice, ResumoDoOcr, ResumoDoTelegram, ResumoDosPontos, ResumoDosVigias,
    RodadaDosVigias, Triador, Vinculos, Worker,
};
use sbf_worker::registro::Falha;

const SQL_BASE: &str = include_str!("../../sbf-inventario/sql/0001-base-bun-v2.sql");

struct Cenario {
    _d: tempfile::TempDir,
    dados: Dados,
    raiz: std::path::PathBuf,
}

fn cenario() -> Cenario {
    let d = tempfile::tempdir().unwrap();
    let cofre = d.path().join("cofre");
    let pasta = d.path().join("dados");
    let raiz = d.path().join("disco");
    for p in [&cofre, &pasta, &raiz] {
        std::fs::create_dir_all(p).unwrap();
    }
    let dados = Dados::novos(&cofre, &pasta);
    Connection::open(&dados.banco)
        .unwrap()
        .execute_batch(SQL_BASE)
        .unwrap();
    Cenario { _d: d, dados, raiz }
}

fn config(c: &Cenario) -> Config {
    Config {
        pastas: vec![PastaVigiada {
            fonte: "disco:teste".into(),
            raiz: c.raiz.clone(),
        }],
        reconciliar_minutos: 1,
        ..Config::default()
    }
}

fn origens(c: &Cenario) -> i64 {
    Connection::open(&c.dados.banco)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM origem", [], |l| l.get(0))
        .unwrap()
}

struct NuvemFalsa(Rc<Cell<u32>>, bool);
impl ColetorDeNuvem for NuvemFalsa {
    fn coletar(&mut self, _: &AtomicBool) -> Result<ResumoDaNuvem, Falha> {
        self.0.set(self.0.get() + 1);
        if self.1 {
            Err(Falha::Externo)
        } else {
            Ok(ResumoDaNuvem {
                listados: 4,
                baixados: 2,
            })
        }
    }
}

struct TriadorFalso(Rc<Cell<u32>>, usize);
impl Triador for TriadorFalso {
    fn ciclo(&mut self, lote: usize, _: &AtomicBool) -> Result<ResumoDaTriagem, Falha> {
        self.0.set(self.0.get() + 1);
        assert_eq!(lote, 25);
        Ok(ResumoDaTriagem {
            enviados: 3,
            sugestoes: 3,
            por_regra: 0,
            na_fila: self.1,
        })
    }
}

#[test]
fn reconciliacao_inicial_e_depois_o_vigia_indexam_e_o_estado_vai_para_o_arquivo() {
    let c = cenario();
    std::fs::write(c.raiz.join("boleto-um.pdf"), "boleto ficticio um").unwrap();
    let mut w = Worker::novo(c.dados.clone(), config(&c), None, None).unwrap();
    let nao = AtomicBool::new(false);
    // Primeiro passo: a reconciliação inicial acha o arquivo que já estava lá.
    w.passo(agora(), Duration::from_millis(10), &nao);
    assert_eq!(origens(&c), 1);
    assert!(w.estado.ultima_coleta.is_some());
    // Depois, um arquivo novo chega pelo vigia (antes da próxima reconciliação).
    std::fs::write(c.raiz.join("boleto-dois.pdf"), "boleto ficticio dois").unwrap();
    for _ in 0..40 {
        w.passo(agora(), Duration::from_millis(100), &nao);
        if origens(&c) == 2 {
            break;
        }
    }
    assert_eq!(origens(&c), 2, "o vigia indexou o arquivo novo");
    let lido = EstadoDoWorker::ler(&c.dados.estado()).expect("estado");
    assert!(lido.rodando(agora()));
    assert_eq!(lido.vigiando, 1);
    assert_eq!(
        lido.ultima_coleta.as_ref().map(|u| u.origem.as_str()),
        Some("pastas")
    );
    w.encerrar();
    assert!(
        !EstadoDoWorker::ler(&c.dados.estado())
            .unwrap()
            .rodando(agora()),
        "parado ao sair"
    );
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(log.contains("iniciou") && log.contains("parou"), "{log}");
    assert!(
        !log.contains("boleto"),
        "nome de arquivo nunca vai ao log: {log}"
    );
    assert!(
        !log.contains(c.raiz.to_str().unwrap()),
        "nem caminho: {log}"
    );
}

#[test]
fn nuvem_so_roda_com_a_coleta_ligada_e_no_intervalo() {
    let c = cenario();
    let n = Rc::new(Cell::new(0));
    let cfg = Config {
        nuvem_minutos: 10,
        ..Config::default()
    };
    let mut w = Worker::novo(
        c.dados.clone(),
        cfg,
        Some(Box::new(NuvemFalsa(n.clone(), false))),
        None,
    )
    .unwrap();
    let nao = AtomicBool::new(false);
    let t0 = agora();
    w.passo(t0, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 0, "coleta desligada em Opções › Nuvens");
    std::fs::write(c.dados.nuvens(), r#"{"coleta_ligada": true}"#).unwrap();
    w.passo(t0 + 1, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1);
    assert!(w.estado.nuvem_ligada);
    assert_eq!(w.estado.ultima_coleta.as_ref().unwrap().origem, "nuvem");
    w.passo(t0 + 60, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1, "antes do intervalo");
    w.passo(t0 + 10 * 60 + 5, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 2);
}

#[test]
fn falha_da_nuvem_conta_e_vai_ao_log_so_como_categoria() {
    let c = cenario();
    std::fs::write(c.dados.nuvens(), r#"{"coleta_ligada": true}"#).unwrap();
    let n = Rc::new(Cell::new(0));
    let mut w = Worker::novo(
        c.dados.clone(),
        Config::default(),
        Some(Box::new(NuvemFalsa(n.clone(), true))),
        None,
    )
    .unwrap();
    w.passo(agora(), Duration::from_millis(1), &AtomicBool::new(false));
    assert_eq!(w.estado.falhas, 1);
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(log.contains("falhou passo=nuvem causa=externo"), "{log}");
}

#[test]
fn triagem_so_na_janela_de_horario_ligada_e_com_lote_configurado() {
    let c = cenario();
    let n = Rc::new(Cell::new(0));
    // Hora local fixa: 12:00 em UTC-3 = 15:00 UTC.
    let meio_dia = agora() - agora() % 86_400 + 86_400 + 15 * 3600; // amanhã, 15:00 UTC
    let cfg = |ligada, ini, fim| Config {
        triagem: ConfigDaTriagem {
            ligada,
            hora_inicial: ini,
            hora_final: fim,
            ..ConfigDaTriagem::default()
        },
        ..Config::default()
    };
    let mut desligada = Worker::novo(
        c.dados.clone(),
        cfg(false, 0, 24),
        None,
        Some(Box::new(TriadorFalso(n.clone(), 5))),
    )
    .unwrap();
    desligada.passo(meio_dia, Duration::from_millis(1), &AtomicBool::new(false));
    assert_eq!(n.get(), 0);
    drop(desligada);
    let mut fora = Worker::novo(
        c.dados.clone(),
        cfg(true, 22, 6),
        None,
        Some(Box::new(TriadorFalso(n.clone(), 5))),
    )
    .unwrap();
    fora.passo(meio_dia, Duration::from_millis(1), &AtomicBool::new(false));
    assert_eq!(n.get(), 0, "meio-dia fora da janela da noite");
    drop(fora);
    let mut dentro = Worker::novo(
        c.dados.clone(),
        cfg(true, 9, 18),
        None,
        Some(Box::new(TriadorFalso(n.clone(), 5))),
    )
    .unwrap();
    dentro.passo(meio_dia, Duration::from_millis(1), &AtomicBool::new(false));
    assert_eq!(n.get(), 1);
    assert_eq!(dentro.estado.fila_triagem, 5);
    assert!(dentro.estado.triagem_ligada);
    // Há fila: o próximo lote vem em 1 min, e não em 15.
    dentro.passo(
        meio_dia + 30,
        Duration::from_millis(1),
        &AtomicBool::new(false),
    );
    assert_eq!(n.get(), 1);
    dentro.passo(
        meio_dia + 61,
        Duration::from_millis(1),
        &AtomicBool::new(false),
    );
    assert_eq!(n.get(), 2);
}

#[test]
fn segunda_instancia_e_recusada_pela_trava() {
    let c = cenario();
    let _a = sbf_worker::trava::Trava::tomar(&c.dados.lock()).unwrap();
    assert!(matches!(
        sbf_worker::trava::Trava::tomar(&c.dados.lock()),
        Err(sbf_worker::Erro::JaRodando)
    ));
}

#[test]
fn sinal_de_parada_encerra_o_laco_e_marca_parado() {
    let c = cenario();
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None).unwrap();
    let parar = std::sync::Arc::new(AtomicBool::new(false));
    let p2 = parar.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        p2.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let inicio = std::time::Instant::now();
    w.rodar(&parar);
    t.join().unwrap();
    assert!(inicio.elapsed() < Duration::from_secs(5));
    assert!(
        !EstadoDoWorker::ler(&c.dados.estado())
            .unwrap()
            .rodando(agora())
    );
}

struct MensageirosFalsos(Rc<Cell<u32>>);
impl ColetorDeMensageiros for MensageirosFalsos {
    fn coletar(&mut self, _: &AtomicBool) -> Result<ResumoDeMensageiros, Falha> {
        self.0.set(self.0.get() + 1);
        Ok(ResumoDeMensageiros {
            mensagens: 5,
            novos: 3,
        })
    }
}

#[test]
fn mensageiros_so_rodam_ligados_e_no_intervalo_do_arquivo() {
    let c = cenario();
    let n = Rc::new(Cell::new(0));
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_mensageiros(Box::new(MensageirosFalsos(n.clone())));
    let nao = AtomicBool::new(false);
    let t0 = agora();
    w.passo(t0, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 0, "sem mensageiros.json: desligado");
    std::fs::write(
        c.dados.mensageiros(),
        r#"{"ligado": false, "intervalo_minutos": 5}"#,
    )
    .unwrap();
    w.passo(t0 + 1, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 0);
    std::fs::write(
        c.dados.mensageiros(),
        r#"{"ligado": true, "intervalo_minutos": 5}"#,
    )
    .unwrap();
    w.passo(t0 + 2, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1);
    assert!(w.estado.mensageiros_ligados);
    assert_eq!(
        w.estado.ultima_coleta.as_ref().unwrap().origem,
        "mensageiros"
    );
    w.passo(t0 + 60, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1, "antes do intervalo");
    w.passo(t0 + 5 * 60 + 5, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 2);
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(log.contains("mensageiros mensagens=5 novos=3"), "{log}");
}

struct GmailFalso(Rc<Cell<u32>>, bool);
impl ColetorDeGmail for GmailFalso {
    fn coletar(&mut self, _: &AtomicBool) -> Result<ResumoDoGmail, Falha> {
        self.0.set(self.0.get() + 1);
        if self.1 {
            Err(Falha::Externo)
        } else {
            Ok(ResumoDoGmail {
                mensagens: 4,
                novos: 2,
            })
        }
    }
}

#[test]
fn gmail_roda_a_cada_gmail_minutos_padrao_30_e_zero_desliga() {
    let c = cenario();
    assert_eq!(Config::default().gmail_minutos, 30);
    let n = Rc::new(Cell::new(0));
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_gmail(Box::new(GmailFalso(n.clone(), false)));
    let nao = AtomicBool::new(false);
    let t0 = agora();
    w.passo(t0, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1, "a primeira coleta é logo");
    assert_eq!(w.estado.ultima_coleta.as_ref().unwrap().origem, "gmail");
    assert_eq!(w.estado.ultima_coleta.as_ref().unwrap().novos, 2);
    w.passo(t0 + 29 * 60, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1, "antes do intervalo");
    w.passo(t0 + 30 * 60 + 1, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 2);
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(log.contains("gmail mensagens=4 novos=2"), "{log}");

    // gmail_minutos = 0 desliga; outro valor muda o intervalo.
    let n = Rc::new(Cell::new(0));
    let desligado = Config {
        gmail_minutos: 0,
        ..Config::default()
    };
    let mut w = Worker::novo(c.dados.clone(), desligado, None, None)
        .unwrap()
        .com_gmail(Box::new(GmailFalso(n.clone(), false)));
    w.passo(t0, Duration::from_millis(1), &nao);
    w.passo(t0 + 3600, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 0);
    let curto = Config {
        gmail_minutos: 5,
        ..Config::default()
    };
    let mut w = Worker::novo(c.dados.clone(), curto, None, None)
        .unwrap()
        .com_gmail(Box::new(GmailFalso(n.clone(), false)));
    w.passo(t0, Duration::from_millis(1), &nao);
    w.passo(t0 + 5 * 60 + 1, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 2);
}

#[test]
fn falha_do_gmail_vira_falha_no_estado_sem_derrubar_o_laco() {
    let c = cenario();
    let n = Rc::new(Cell::new(0));
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_gmail(Box::new(GmailFalso(n.clone(), true)));
    w.passo(agora(), Duration::from_millis(1), &AtomicBool::new(false));
    assert_eq!(n.get(), 1);
    assert_eq!(w.estado.falhas, 1);
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(log.contains("gmail"), "{log}");
}

/// Um Gmail cuja autorização venceu até a "pessoa" entrar de novo (`liberado`).
struct GmailVencido {
    chamadas: Rc<Cell<u32>>,
    liberado: Rc<Cell<bool>>,
}
impl ColetorDeGmail for GmailVencido {
    fn coletar(&mut self, _: &AtomicBool) -> Result<ResumoDoGmail, Falha> {
        self.chamadas.set(self.chamadas.get() + 1);
        if self.liberado.get() {
            Ok(ResumoDoGmail {
                mensagens: 1,
                novos: 1,
            })
        } else {
            Err(Falha::Autorizacao)
        }
    }
    fn marca_da_credencial(&mut self) -> String {
        format!("token-{}", self.liberado.get())
    }
    fn contas_vencidas(&mut self) -> Vec<String> {
        if self.liberado.get() {
            Vec::new()
        } else {
            vec!["gmail".to_owned()]
        }
    }
}

#[test]
fn gmail_com_autorizacao_vencida_nao_martela_ate_o_proximo_login() {
    let c = cenario();
    let chamadas = Rc::new(Cell::new(0));
    let liberado = Rc::new(Cell::new(false));
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_gmail(Box::new(GmailVencido {
            chamadas: chamadas.clone(),
            liberado: liberado.clone(),
        }));
    let nao = AtomicBool::new(false);
    let t0 = agora();
    w.passo(t0, Duration::from_millis(1), &nao);
    assert_eq!(chamadas.get(), 1);
    assert_eq!(w.estado.gmail_contas_vencidas, 1);
    assert_eq!(w.estado.falhas, 1);
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(log.contains("causa=autorizacao"), "{log}");
    assert!(log.contains("causa=autorizacao conta=gmail"), "{log}");
    assert!(!log.contains("causa=externo"), "{log}");

    // Horas depois, com a autorização ainda vencida: nenhuma chamada nova, nenhuma falha nova.
    for minutos in [1, 2, 31, 90, 600] {
        w.passo(t0 + minutos * 60, Duration::from_millis(1), &nao);
    }
    assert_eq!(chamadas.get(), 1, "não martela o Google");
    assert_eq!(w.estado.falhas, 1);
    assert_eq!(w.estado.gmail_contas_vencidas, 1);

    // A pessoa entra: a próxima volta (no máximo um minuto depois) coleta e limpa o aviso.
    liberado.set(true);
    w.passo(t0 + 601 * 60, Duration::from_millis(1), &nao);
    assert_eq!(chamadas.get(), 2);
    assert_eq!(w.estado.gmail_contas_vencidas, 0);
    assert_eq!(w.estado.ultima_coleta.as_ref().unwrap().origem, "gmail");
}

/// Duas contas: a `gmail-2` está vencida, a outra coleta normalmente.
struct GmailMisto(Rc<Cell<u32>>);
impl ColetorDeGmail for GmailMisto {
    fn coletar(&mut self, _: &AtomicBool) -> Result<ResumoDoGmail, Falha> {
        self.0.set(self.0.get() + 1);
        Ok(ResumoDoGmail {
            mensagens: 2,
            novos: 1,
        })
    }
    fn contas_vencidas(&mut self) -> Vec<String> {
        vec!["gmail-2".to_owned()]
    }
}

#[test]
fn uma_conta_vencida_e_registrada_uma_vez_e_as_outras_seguem_coletando() {
    let c = cenario();
    let n = Rc::new(Cell::new(0));
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_gmail(Box::new(GmailMisto(n.clone())));
    let nao = AtomicBool::new(false);
    let t0 = agora();
    w.passo(t0, Duration::from_millis(1), &nao);
    w.passo(t0 + 31 * 60, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 2, "o worker não suspende: a outra conta continua");
    assert_eq!(w.estado.gmail_contas_vencidas, 1);
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert_eq!(
        log.matches("falhou passo=gmail causa=autorizacao conta=gmail-2")
            .count(),
        1,
        "registrada ao vencer, não a cada coleta: {log}"
    );
    assert!(log.contains("gmail mensagens=2 novos=1"), "{log}");
}

struct RoteirosFalsos(Rc<Cell<u32>>);
impl sbf_worker::laco::ColetorDeRoteiros for RoteirosFalsos {
    fn executar_devidos(
        &mut self,
        _: u64,
        _: &AtomicBool,
    ) -> Result<sbf_worker::laco::ResumoDeRoteiros, Falha> {
        self.0.set(self.0.get() + 1);
        Ok(sbf_worker::laco::ResumoDeRoteiros {
            executados: 2,
            baixados: 3,
            novos: 1,
        })
    }
}

#[test]
fn roteiros_so_rodam_com_o_banco_e_de_cinco_em_cinco_minutos() {
    let c = cenario();
    let n = Rc::new(Cell::new(0));
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_roteiros(Box::new(RoteirosFalsos(n.clone())));
    let nao = AtomicBool::new(false);
    let t0 = agora();
    w.passo(t0, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 0, "sem roteiros.sqlite: nada a fazer");
    std::fs::write(c.dados.pasta.join("roteiros.sqlite"), b"").unwrap();
    w.passo(t0 + 1, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1);
    assert_eq!(w.estado.ultima_coleta.as_ref().unwrap().origem, "roteiros");
    w.passo(t0 + 60, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1, "antes dos 5 minutos");
    w.passo(t0 + 5 * 60 + 5, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 2);
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(log.contains("roteiros executados=2 baixados=3"), "{log}");
}

// -- índice local e pontos de atenção (spec 10) ----------------------------------------------

struct IndexadorFalso(Rc<Cell<u32>>, bool);
impl Indexador for IndexadorFalso {
    fn atualizar(&mut self, _: &AtomicBool) -> Result<Option<ResumoDoIndice>, Falha> {
        self.0.set(self.0.get() + 1);
        if self.1 {
            return Ok(None);
        }
        Ok(Some(ResumoDoIndice {
            embutidos: 3,
            mantidos: 7,
            removidos: 1,
        }))
    }
}

struct AnalistaFalso(Rc<Cell<u32>>);
impl Analista for AnalistaFalso {
    fn analisar(&mut self) -> Result<ResumoDosPontos, Falha> {
        self.0.set(self.0.get() + 1);
        Ok(ResumoDosPontos {
            novos: 2,
            reabertos: 0,
            fechados: 1,
        })
    }
}

#[test]
fn indice_de_meia_em_meia_hora_e_pontos_de_seis_em_seis_horas() {
    let c = cenario();
    let (i, p) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_indice(Box::new(IndexadorFalso(i.clone(), false)))
        .com_pontos(Box::new(AnalistaFalso(p.clone())));
    let nao = AtomicBool::new(false);
    let t0 = agora();
    w.passo(t0, Duration::from_millis(1), &nao);
    assert_eq!((i.get(), p.get()), (1, 1), "a primeira volta já roda");
    w.passo(t0 + 60, Duration::from_millis(1), &nao);
    assert_eq!((i.get(), p.get()), (1, 1));
    w.passo(t0 + 31 * 60, Duration::from_millis(1), &nao);
    assert_eq!((i.get(), p.get()), (2, 1));
    w.passo(t0 + 6 * 3600 + 5, Duration::from_millis(1), &nao);
    assert_eq!((i.get(), p.get()), (3, 2));
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(
        log.contains("indice embutidos=3 mantidos=7 removidos=1"),
        "{log}"
    );
    assert!(
        log.contains("pontos novos=2 reabertos=0 fechados=1"),
        "{log}"
    );
}

#[test]
fn indice_sem_modelo_baixado_nao_e_falha() {
    let c = cenario();
    let i = Rc::new(Cell::new(0));
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_indice(Box::new(IndexadorFalso(i.clone(), true)));
    w.passo(agora(), Duration::from_millis(1), &AtomicBool::new(false));
    assert_eq!(i.get(), 1);
    assert_eq!(w.estado.falhas, 0);
}

// -- OCR das imagens novas ---------------------------------------------------------------------

/// Devolve os resumos na ordem, e o último para sempre.
struct LeitorFalso(Rc<Cell<u32>>, Vec<ResumoDoOcr>);
impl LeitorDeImagens for LeitorFalso {
    fn ler_novas(&mut self, _: &AtomicBool) -> Result<ResumoDoOcr, Falha> {
        let n = self.0.get() as usize;
        self.0.set(self.0.get() + 1);
        Ok(self.1[n.min(self.1.len() - 1)])
    }
}

struct TelegramFalso(Rc<Cell<u32>>);
impl ColetorDeTelegram for TelegramFalso {
    fn coletar(&mut self, _: &AtomicBool) -> Result<ResumoDoTelegram, Falha> {
        self.0.set(self.0.get() + 1);
        Ok(ResumoDoTelegram {
            conversas: 2,
            novos: 4,
        })
    }
}

#[test]
fn ocr_roda_a_cada_minuto_e_logo_de_novo_se_sobrou_imagem() {
    let c = cenario();
    let n = Rc::new(Cell::new(0));
    let resumos = vec![
        ResumoDoOcr {
            lidas: 2,
            sem_texto: 1,
            falhas: 0,
            pendentes: true,
            indisponivel: false,
            causa: None,
        },
        ResumoDoOcr {
            lidas: 1,
            ..ResumoDoOcr::default()
        },
    ];
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_ocr(Box::new(LeitorFalso(n.clone(), resumos)));
    let nao = AtomicBool::new(false);
    let t0 = agora();
    w.passo(t0, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1, "a primeira volta já roda");
    w.passo(t0 + 1, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 2, "sobrou imagem: roda de novo na volta seguinte");
    w.passo(t0 + 2, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 2, "não sobrou: espera o minuto");
    w.passo(t0 + 62, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 3);
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(log.contains("ocr lidas=2 sem_texto=1 falhas=0"), "{log}");
}

#[test]
fn ocr_que_so_falha_nao_gira_a_cada_tique_espera_e_registra_a_causa() {
    let c = cenario();
    let n = Rc::new(Cell::new(0));
    let so_falhas = ResumoDoOcr {
        falhas: 10,
        pendentes: true,
        causa: Some("formato"),
        ..ResumoDoOcr::default()
    };
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_ocr(Box::new(LeitorFalso(n.clone(), vec![so_falhas])));
    let nao = AtomicBool::new(false);
    let t0 = agora();
    w.passo(t0, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1);
    for s in 1..=4 {
        w.passo(t0 + s * 2, Duration::from_millis(1), &nao);
    }
    assert_eq!(n.get(), 1, "o lote só falhou: não repete a cada tique");
    w.passo(t0 + 299, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1, "ainda no recuo de 5 min");
    w.passo(t0 + 300, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 2, "passado o recuo, tenta de novo");
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(
        log.contains("ocr lidas=0 sem_texto=0 falhas=10 causa=formato"),
        "{log}"
    );
    assert_eq!(w.estado.falhas, 0, "falha de imagem não é falha do worker");
}

#[test]
fn ocr_indisponivel_ou_sem_nada_novo_nao_escreve_no_log_nem_conta_falha() {
    let c = cenario();
    let n = Rc::new(Cell::new(0));
    let indisponivel = ResumoDoOcr {
        indisponivel: true,
        ..ResumoDoOcr::default()
    };
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_ocr(Box::new(LeitorFalso(n.clone(), vec![indisponivel])));
    w.passo(agora(), Duration::from_millis(1), &AtomicBool::new(false));
    assert_eq!(n.get(), 1);
    assert_eq!(w.estado.falhas, 0);
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(!log.contains("ocr "), "{log}");
}

// -- passada de padrões --------------------------------------------------------------------------

/// Devolve os resumos na ordem (falha com `None`), e o último para sempre.
struct PassadaFalsa(Rc<Cell<u32>>, Vec<Option<ResumoDaPassada>>);
impl PassadaDePadroes for PassadaFalsa {
    fn lote(&mut self, _: &AtomicBool) -> Result<ResumoDaPassada, Falha> {
        let n = self.0.get() as usize;
        self.0.set(self.0.get() + 1);
        self.1[n.min(self.1.len() - 1)].ok_or(Falha::Banco)
    }
}

fn lote_de(lidos: usize, feitos: u64, total: u64) -> Option<ResumoDaPassada> {
    Some(ResumoDaPassada {
        lidos,
        feitos,
        total,
    })
}

#[test]
fn passada_de_padroes_faz_lotes_com_pausa_e_volta_ao_minuto_quando_acaba() {
    let c = cenario();
    let n = Rc::new(Cell::new(0));
    let resumos = vec![
        lote_de(25, 25, 60),
        lote_de(25, 50, 60),
        lote_de(10, 60, 60),
        lote_de(0, 60, 60),
    ];
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_passada_de_padroes(Box::new(PassadaFalsa(n.clone(), resumos)));
    let nao = AtomicBool::new(false);
    let t0 = agora();
    w.passo(t0, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1, "a primeira volta já roda");
    w.passo(t0, Duration::from_millis(1), &nao);
    assert_eq!(
        n.get(),
        1,
        "há o que ler, mas o lote seguinte espera a pausa de 1 s: nunca laço quente"
    );
    w.passo(t0 + 1, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 2);
    w.passo(t0 + 2, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 3);
    w.passo(t0 + 3, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 4, "o lote vazio acaba a passada");
    w.passo(t0 + 40, Duration::from_millis(1), &nao);
    assert_eq!(
        n.get(),
        4,
        "sem trabalho: só volta no intervalo de um minuto"
    );
    w.passo(t0 + 80, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 5);
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(log.contains("padroes: 60 de 60"), "{log}");
    // O log não vira uma linha por lote: três lotes em poucos segundos, no máximo uma linha de progresso.
    assert_eq!(log.matches("padroes: ").count(), 2, "{log}");
    assert_eq!(w.estado.falhas, 0);
}

#[test]
fn passada_de_padroes_que_falha_espera_cinco_minutos_e_conta_a_falha() {
    let c = cenario();
    let n = Rc::new(Cell::new(0));
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_passada_de_padroes(Box::new(PassadaFalsa(n.clone(), vec![None])));
    let nao = AtomicBool::new(false);
    let t0 = agora();
    w.passo(t0, Duration::from_millis(1), &nao);
    for s in 1..=4 {
        w.passo(t0 + s * 2, Duration::from_millis(1), &nao);
    }
    assert_eq!(n.get(), 1, "não gira em cima do mesmo erro");
    w.passo(t0 + 299, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1);
    w.passo(t0 + 300, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 2);
    assert_eq!(w.estado.falhas, 2);
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(log.contains("falhou passo=padroes causa=banco"), "{log}");
}

#[test]
fn telegram_coleta_no_intervalo_do_worker_json_e_registra_sem_conteudo() {
    let c = cenario();
    let n = Rc::new(Cell::new(0));
    let cfg = Config {
        telegram_minutos: 15,
        ..Config::default()
    };
    let mut w = Worker::novo(c.dados.clone(), cfg, None, None)
        .unwrap()
        .com_telegram(Box::new(TelegramFalso(n.clone())));
    let nao = AtomicBool::new(false);
    let t0 = agora();
    w.passo(t0, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1, "a primeira coleta é logo");
    assert_eq!(w.estado.ultima_coleta.as_ref().unwrap().origem, "telegram");
    assert_eq!(w.estado.ultima_coleta.as_ref().unwrap().novos, 4);
    w.passo(t0 + 14 * 60, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1, "antes do intervalo");
    w.passo(t0 + 15 * 60 + 1, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 2);
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(log.contains("telegram conversas=2 novos=4"), "{log}");
}

#[test]
fn telegram_minutos_tem_padrao_15_e_zero_desliga() {
    assert_eq!(Config::default().telegram_minutos, 15);
    let c = cenario();
    let n = Rc::new(Cell::new(0));
    let cfg = Config {
        telegram_minutos: 0,
        ..Config::default()
    };
    let mut w = Worker::novo(c.dados.clone(), cfg, None, None)
        .unwrap()
        .com_telegram(Box::new(TelegramFalso(n.clone())));
    w.passo(agora(), Duration::from_millis(1), &AtomicBool::new(false));
    assert_eq!(n.get(), 0);
}

// -- O estado aparece logo e não envelhece num passo longo --------------------------------------

/// Um OCR que demora (faz de varredura inicial longa) e avisa quando terminou.
struct LeitorLento(Arc<AtomicBool>, Duration);
impl LeitorDeImagens for LeitorLento {
    fn ler_novas(&mut self, _: &AtomicBool) -> Result<ResumoDoOcr, Falha> {
        std::thread::sleep(self.1);
        self.0.store(true, Ordering::Relaxed);
        Ok(ResumoDoOcr::default())
    }
}

#[test]
fn rodar_grava_o_estado_logo_e_o_renova_durante_um_passo_longo() {
    let c = cenario();
    // Um estado velho de outro processo, como o que ficou depois do reinício do serviço.
    let velho = EstadoDoWorker {
        pid: 1,
        ..EstadoDoWorker::default()
    };
    std::fs::write(c.dados.estado(), serde_json::to_vec(&velho).unwrap()).unwrap();

    let terminou = Arc::new(AtomicBool::new(false));
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_ocr(Box::new(LeitorLento(
            terminou.clone(),
            Duration::from_millis(3500),
        )))
        .com_batimento(1);
    let cancelar = AtomicBool::new(false);
    let estado = c.dados.estado();
    let mut vistos = std::collections::BTreeSet::new();
    let mut primeiro_pid = None;
    std::thread::scope(|s| {
        let observador = s.spawn(|| {
            let t0 = std::time::Instant::now();
            while !terminou.load(Ordering::Relaxed) && t0.elapsed() < Duration::from_secs(15) {
                if let Some(e) = EstadoDoWorker::ler(&estado)
                    && e.pid == std::process::id()
                {
                    primeiro_pid.get_or_insert(e.pid);
                    vistos.insert(e.atualizado_em);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            cancelar.store(true, Ordering::Relaxed);
        });
        w.rodar(&cancelar);
        observador.join().unwrap();
    });
    assert_eq!(primeiro_pid, Some(std::process::id()), "pid novo logo");
    assert!(
        vistos.len() >= 3,
        "o estado renovou durante o passo longo: {vistos:?}"
    );
}

struct ReconhecedorFalso(Rc<RefCell<Vec<(String, String)>>>);
impl ReconhecedorDePastas for ReconhecedorFalso {
    fn reconhecer(&mut self, a: &ArquivoNovo, _: &AtomicBool) -> Result<(), Falha> {
        let nome = a
            .caminho
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(a.sha256.len(), 64, "o hook recebe o sha256 do conteúdo");
        self.0.borrow_mut().push((nome, a.fonte.clone()));
        Ok(())
    }
}

#[test]
fn o_vigia_reconhece_o_arquivo_novo_e_a_reconciliacao_nao_o_acervo_antigo() {
    use sbf_coleta::pastas::{Opcoes, Varredor};
    let c = cenario();
    std::fs::write(c.raiz.join("antigo.pdf"), "boleto ficticio antigo").unwrap();
    // O acervo antigo foi indexado antes de a Caixa de entrada existir neste banco.
    {
        let conn = sbf_worker::banco::abrir(&c.dados.banco).unwrap();
        let mut v = Varredor::novo(
            &conn,
            "disco:teste",
            &c.raiz,
            Opcoes {
                cofre: c.dados.cofre.clone(),
                ..Opcoes::default()
            },
        )
        .unwrap();
        v.varrer(&AtomicBool::new(false)).unwrap();
        v.finalizar("concluida").unwrap();
    }
    assert_eq!(origens(&c), 1);
    std::thread::sleep(Duration::from_millis(20));
    let vistos = Rc::new(RefCell::new(Vec::new()));
    let mut w = Worker::novo(c.dados.clone(), config(&c), None, None)
        .unwrap()
        .com_reconhecimento_das_pastas(Box::new(ReconhecedorFalso(vistos.clone())));
    let nao = AtomicBool::new(false);
    // A reconciliação inicial revê o arquivo antigo e não o reconhece.
    w.passo(agora(), Duration::from_millis(10), &nao);
    assert!(vistos.borrow().is_empty());
    // O que chega depois, pelo vigia, passa pelo reconhecimento.
    std::fs::write(c.raiz.join("novo.pdf"), "boleto ficticio novo").unwrap();
    for _ in 0..40 {
        w.passo(agora(), Duration::from_millis(100), &nao);
        if !vistos.borrow().is_empty() {
            break;
        }
    }
    assert_eq!(
        vistos.borrow().as_slice(),
        [("novo.pdf".to_owned(), "disco:teste".to_owned())]
    );
    w.encerrar();
}

#[test]
fn o_arquivo_que_chegou_com_o_worker_parado_e_reconhecido_pela_reconciliacao() {
    let c = cenario();
    // A Caixa de entrada passa a existir; depois o arquivo chega, sem worker rodando.
    sbf_inventario::caixa_de_entrada::garantir_tabela(
        &sbf_worker::banco::abrir(&c.dados.banco).unwrap(),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(c.raiz.join("parado.pdf"), "boleto ficticio chegou parado").unwrap();
    let vistos = Rc::new(RefCell::new(Vec::new()));
    let mut w = Worker::novo(c.dados.clone(), config(&c), None, None)
        .unwrap()
        .com_reconhecimento_das_pastas(Box::new(ReconhecedorFalso(vistos.clone())));
    // Um passo só: a reconciliação inicial indexa o arquivo e o reconhece.
    w.passo(agora(), Duration::from_millis(10), &AtomicBool::new(false));
    assert_eq!(
        vistos.borrow().as_slice(),
        [("parado.pdf".to_owned(), "disco:teste".to_owned())]
    );
    w.encerrar();
}

/// Um reconhecedor que diz o que ligou sozinho ao controle depois de cada arquivo.
struct ReconhecedorQueLiga(Vinculos);
impl ReconhecedorDePastas for ReconhecedorQueLiga {
    fn reconhecer(&mut self, _: &ArquivoNovo, _: &AtomicBool) -> Result<(), Falha> {
        Ok(())
    }
    fn vinculos_do_ultimo(&mut self) -> Vinculos {
        self.0
    }
}

#[test]
fn o_vinculo_automatico_vira_uma_linha_de_log_so_com_a_contagem() {
    let c = cenario();
    sbf_inventario::caixa_de_entrada::garantir_tabela(
        &sbf_worker::banco::abrir(&c.dados.banco).unwrap(),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(c.raiz.join("chegou.pdf"), "contracheque ficticio").unwrap();
    let mut w = Worker::novo(c.dados.clone(), config(&c), None, None)
        .unwrap()
        .com_reconhecimento_das_pastas(Box::new(ReconhecedorQueLiga(Vinculos {
            novos: 1,
            falha: None,
        })));
    w.passo(agora(), Duration::from_millis(10), &AtomicBool::new(false));
    w.encerrar();
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(log.contains("vinculou automaticamente n=1"), "{log}");
    assert!(!log.contains("falhou"), "{log}");
    assert!(!log.contains("chegou.pdf"), "o log não cita o arquivo");
}

#[test]
fn falha_ao_ligar_ao_controle_vira_aviso_e_nao_derruba_o_reconhecimento() {
    let c = cenario();
    sbf_inventario::caixa_de_entrada::garantir_tabela(
        &sbf_worker::banco::abrir(&c.dados.banco).unwrap(),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(c.raiz.join("chegou.pdf"), "contracheque ficticio").unwrap();
    let mut w = Worker::novo(c.dados.clone(), config(&c), None, None)
        .unwrap()
        .com_reconhecimento_das_pastas(Box::new(ReconhecedorQueLiga(Vinculos {
            novos: 0,
            falha: Some(Falha::Banco),
        })));
    w.passo(agora(), Duration::from_millis(10), &AtomicBool::new(false));
    w.encerrar();
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert!(
        log.contains("falhou passo=vinculo-automatico causa=banco"),
        "{log}"
    );
    assert!(!log.contains("passo=reconhecimento"), "{log}");
    assert!(!log.contains("vinculou automaticamente"), "{log}");
}

// ---------------------------------------------------------------- ponte com o Chico Hub (spec 18)

fn preparo_do_hub() -> sbf_worker::laco::PreparoDoHub {
    use sbf_hub::falso::PlanoFalso;
    let d = |t: &str| sbf_livro_data(t);
    sbf_worker::laco::PreparoDoHub {
        credenciais: Some(sbf_hub::Credenciais::novas(
            "id-de-teste",
            "segredo-de-teste",
        )),
        plano: Some(Box::new(PlanoFalso::novo(d("2026-12-01"), vec![]))),
        rita: None,
        recebedor: None,
        ordens: None,
    }
}

fn sbf_livro_data(t: &str) -> sbf_livro::Data {
    sbf_livro::Data::de_iso(t).unwrap()
}

/// Roda o laço por `ms` e devolve o log.
fn rodar_por(c: &Cenario, w: &mut Worker, ms: u64) -> String {
    let cancelar = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(ms));
            cancelar.store(true, Ordering::Relaxed);
        });
        w.rodar(&cancelar);
    });
    std::fs::read_to_string(c.dados.log()).unwrap()
}

#[test]
fn hub_desligado_nao_sobe_a_ponte_nem_toca_o_estado() {
    let c = cenario();
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_hub(preparo_do_hub());
    let log = rodar_por(&c, &mut w, 1500);
    assert!(!log.contains("hub evento="), "{log}");
    let e = EstadoDoWorker::ler(&c.dados.estado()).unwrap();
    assert_eq!(e.hub, None);
}

#[test]
fn hub_ativo_sem_o_plano_diz_que_o_plano_esta_indisponivel() {
    let c = cenario();
    let mut config = Config::default();
    config.hub.ativo = true;
    let mut w = Worker::novo(c.dados.clone(), config, None, None).unwrap();
    let log = rodar_por(&c, &mut w, 1500);
    assert!(
        log.contains("hub evento=plano_do_hub_indisponivel"),
        "{log}"
    );
    let e = EstadoDoWorker::ler(&c.dados.estado()).unwrap();
    assert_eq!(
        e.hub,
        Some(sbf_hub::EstadoDaPonte::Desconectada {
            motivo: "plano do hub indisponível".to_owned()
        })
    );
}

#[test]
fn hub_ativo_com_plano_sobe_a_ponte_em_thread_propria_e_o_estado_vai_ao_arquivo() {
    let c = cenario();
    let mut config = Config::default();
    config.hub.ativo = true;
    // Porta fechada: a ponte conecta, falha e fica em "sem conexão" sem travar o laço de 1 s.
    config.hub.base = "http://127.0.0.1:9".to_owned();
    let mut w = Worker::novo(c.dados.clone(), config, None, None)
        .unwrap()
        .com_hub(preparo_do_hub());
    let t0 = std::time::Instant::now();
    let log = rodar_por(&c, &mut w, 2500);
    assert!(
        t0.elapsed() < Duration::from_secs(8),
        "a saída não espera a ponte"
    );
    assert!(log.contains("hub evento=conectando"), "{log}");
    assert!(log.contains("hub evento=sem_conexao"), "{log}");
    assert!(
        !log.contains("segredo-de-teste") && !log.contains("id-de-teste"),
        "{log}"
    );
    let e = EstadoDoWorker::ler(&c.dados.estado()).unwrap();
    assert!(matches!(
        e.hub,
        Some(sbf_hub::EstadoDaPonte::Desconectada { ref motivo }) if motivo == "sem conexão com o Gateway"
    ));
}

#[test]
fn hub_ativo_com_plano_mas_sem_credencial_diz_o_que_falta() {
    let c = cenario();
    let mut config = Config::default();
    config.hub.ativo = true;
    let mut preparo = preparo_do_hub();
    preparo.credenciais = None;
    let mut w = Worker::novo(c.dados.clone(), config, None, None)
        .unwrap()
        .com_hub(preparo);
    let log = rodar_por(&c, &mut w, 1200);
    assert!(log.contains("hub evento=sem_credencial_do_hub"), "{log}");
    let e = EstadoDoWorker::ler(&c.dados.estado()).unwrap();
    assert!(matches!(
        e.hub,
        Some(sbf_hub::EstadoDaPonte::Desconectada { ref motivo }) if motivo.contains("sbf hub credencial")
    ));
}

/// O Gmail que demora: o passo do laço fica preso aqui, como na varredura inicial de uma pasta
/// grande (minutos, no cofre de verdade).
struct GmailLento(u64);
impl ColetorDeGmail for GmailLento {
    fn coletar(&mut self, _: &AtomicBool) -> Result<ResumoDoGmail, Falha> {
        std::thread::sleep(Duration::from_millis(self.0));
        Ok(ResumoDoGmail::default())
    }
}

/// O estado da ponte e os eventos dela chegam ao `worker-estado.json` e ao `worker.log` ENQUANTO
/// o passo está preso num trabalho longo. Antes, o laço só os copiava no fim do passo: com a
/// varredura inicial de uma pasta grande o arquivo ficava com `"hub": null` e o log sem evento
/// `hub` por minutos, e `sbf hub estado` dizia "sem estado ainda" com a ponte já publicando.
#[test]
fn o_estado_da_ponte_chega_ao_arquivo_com_o_passo_preso_num_trabalho_longo() {
    let c = cenario();
    let mut config = Config::default();
    config.hub.ativo = true;
    config.hub.base = "http://127.0.0.1:9".to_owned();
    let mut w = Worker::novo(c.dados.clone(), config, None, None)
        .unwrap()
        .com_gmail(Box::new(GmailLento(3_000)))
        .com_hub(preparo_do_hub());
    let visto = std::sync::Mutex::new(None);
    let cancelar = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            // O passo está dentro do Gmail lento (3 s); espera a ponte ter tentado.
            std::thread::sleep(Duration::from_millis(1_500));
            let estado = EstadoDoWorker::ler(&c.dados.estado()).and_then(|e| e.hub);
            let log = std::fs::read_to_string(c.dados.log()).unwrap_or_default();
            *visto.lock().unwrap() = Some((estado, log));
            std::thread::sleep(Duration::from_millis(2_500));
            cancelar.store(true, Ordering::Relaxed);
        });
        w.rodar(&cancelar);
    });
    let (estado, log) = visto.lock().unwrap().take().unwrap();
    assert!(
        matches!(
            estado,
            Some(sbf_hub::EstadoDaPonte::Desconectada { ref motivo }) if motivo == "sem conexão com o Gateway"
        ),
        "o estado da ponte tem de estar no arquivo com o passo ainda preso: {estado:?}"
    );
    assert!(log.contains("hub evento=conectando"), "{log}");
    assert!(log.contains("hub evento=sem_conexao"), "{log}");
}

// -- Fontes: recuo, estado e "coletar agora" --------------------------------------------------

/// Um Gmail que sempre recusa a autorização e **não** consegue marcar a conta como vencida (o
/// chaveiro não grava): `contas_vencidas` vazio. Só a marca da credencial o segura.
struct GmailSemMarca {
    chamadas: Rc<Cell<u32>>,
    token: Rc<Cell<u32>>,
}
impl ColetorDeGmail for GmailSemMarca {
    fn coletar(&mut self, _: &AtomicBool) -> Result<ResumoDoGmail, Falha> {
        self.chamadas.set(self.chamadas.get() + 1);
        Err(Falha::Autorizacao)
    }
    fn marca_da_credencial(&mut self) -> String {
        self.token.get().to_string()
    }
}

#[test]
fn autorizacao_recusada_registra_uma_linha_e_so_volta_quando_a_credencial_muda() {
    let c = cenario();
    let chamadas = Rc::new(Cell::new(0));
    let token = Rc::new(Cell::new(1));
    let mut w = Worker::novo(c.dados.clone(), Config::default(), None, None)
        .unwrap()
        .com_gmail(Box::new(GmailSemMarca {
            chamadas: chamadas.clone(),
            token: token.clone(),
        }));
    let nao = AtomicBool::new(false);
    let t0 = agora();
    for minuto in 0..120 {
        w.passo(t0 + minuto * 60, Duration::from_millis(1), &nao);
    }
    assert_eq!(chamadas.get(), 1);
    let log = std::fs::read_to_string(c.dados.log()).unwrap();
    assert_eq!(log.matches("causa=autorizacao").count(), 1, "{log}");
    let f = &w.fontes()["gmail"];
    assert_eq!(f.falhas_seguidas, 1);
    assert_eq!(f.ultimo_erro.as_deref(), Some("autorizacao"));
    token.set(2);
    w.passo(t0 + 121 * 60, Duration::from_millis(1), &nao);
    assert_eq!(chamadas.get(), 2);
}

#[test]
fn falha_passageira_recua_um_dois_quatro_intervalos_ate_seis_horas() {
    let c = cenario();
    std::fs::write(c.dados.nuvens(), r#"{"coleta_ligada": true}"#).unwrap();
    let n = Rc::new(Cell::new(0));
    let cfg = Config {
        nuvem_minutos: 60,
        ..Config::default()
    };
    let mut w = Worker::novo(
        c.dados.clone(),
        cfg,
        Some(Box::new(NuvemFalsa(n.clone(), true))),
        None,
    )
    .unwrap();
    let nao = AtomicBool::new(false);
    let t0 = agora();
    let h = 3600;
    // Tentativas em 0, +1 h, +2 h, +4 h, +6 h (teto), +6 h.
    for (quando, esperadas) in [
        (0, 1),
        (h - 1, 1),
        (h, 2),
        (3 * h - 1, 2),
        (3 * h, 3),
        (7 * h - 1, 3),
        (7 * h, 4),
        (13 * h - 1, 4),
        (13 * h, 5),
        (19 * h, 6),
    ] {
        w.passo(t0 + quando, Duration::from_millis(1), &nao);
        assert_eq!(n.get(), esperadas, "em +{quando} s");
    }
    assert_eq!(w.fontes()["nuvem"].falhas_seguidas, 6);
    assert_eq!(w.fontes()["nuvem"].ultima_boa, None);
}

#[test]
fn estado_das_fontes_vai_ao_arquivo_sobrevive_a_subida_e_coletar_agora_adianta() {
    let c = cenario();
    std::fs::write(c.dados.nuvens(), r#"{"coleta_ligada": true}"#).unwrap();
    let n = Rc::new(Cell::new(0));
    let t0 = agora();
    let nao = AtomicBool::new(false);
    let nova = |n: &Rc<Cell<u32>>| {
        Worker::novo(
            c.dados.clone(),
            Config::default(),
            Some(Box::new(NuvemFalsa(n.clone(), false))),
            None,
        )
        .unwrap()
    };
    let mut w = nova(&n);
    w.passo(t0, Duration::from_millis(1), &nao);
    let lidas = sbf_worker::estado::fontes(&c.dados.pasta);
    assert_eq!(lidas["nuvem"].ultima_boa, Some(t0 as i64));
    assert_eq!(lidas["nuvem"].dado_ate, Some(t0 as i64));
    w.passo(t0 + 60, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 1);
    sbf_worker::estado::pedir_coleta(&c.dados.pasta).unwrap();
    w.passo(t0 + 61, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 2, "o pedido adianta a coleta");
    w.passo(t0 + 62, Duration::from_millis(1), &nao);
    assert_eq!(n.get(), 2, "o pedido é consumido");
    w.encerrar();
    let de_novo = nova(&n);
    assert_eq!(de_novo.fontes()["nuvem"].ultima_boa, Some(t0 as i64 + 61));
}

type RespostasDaPluggy = Rc<RefCell<Vec<Result<Option<ResumoDaPluggy>, Falha>>>>;

struct PluggyFalsa {
    respostas: RespostasDaPluggy,
    chamadas: Rc<Cell<usize>>,
}

impl ColetorDePluggy for PluggyFalsa {
    fn coletar(&mut self, _: &AtomicBool) -> Result<Option<ResumoDaPluggy>, Falha> {
        self.chamadas.set(self.chamadas.get() + 1);
        self.respostas.borrow_mut().remove(0)
    }
}

#[test]
fn pluggy_anota_cada_conta_com_o_dado_mais_velho_e_respeita_o_intervalo() {
    let d = tempfile::tempdir().expect("pasta");
    let dados = Dados::novos(&d.path().join("cofre"), &d.path().join("dados"));
    let resumo = |parcial| {
        Ok(Some(ResumoDaPluggy {
            transacoes: 7,
            novas: 2,
            faturas: 1,
            parcial,
            contas: vec![("Banco A".into(), Some(50)), ("Banco B".into(), Some(20))],
        }))
    };
    let respostas = Rc::new(RefCell::new(vec![
        resumo(false),
        resumo(true),
        Err(Falha::Autorizacao),
    ]));
    let chamadas = Rc::new(Cell::new(0));
    let mut w = Worker::novo(dados.clone(), Config::default(), None, None)
        .expect("worker")
        .com_pluggy(Box::new(PluggyFalsa {
            respostas,
            chamadas: Rc::clone(&chamadas),
        }));
    let t0 = 2_000_000_000;
    let parar = AtomicBool::new(false);
    w.passo(t0, Duration::ZERO, &parar);
    assert_eq!(w.fontes()["pluggy"].dado_ate, Some(20));
    assert_eq!(w.fontes()["pluggy:Banco A"].dado_ate, Some(50));
    assert_eq!(w.estado.ultima_coleta.as_ref().map(|u| u.novos), Some(2));
    // Antes de 180 minutos, nada.
    w.passo(t0 + 179 * 60, Duration::ZERO, &parar);
    assert_eq!(chamadas.get(), 1);
    w.passo(t0 + 180 * 60, Duration::ZERO, &parar);
    assert_eq!(w.fontes()["pluggy"].falhas_seguidas, 1, "parcial é falha");
    assert_eq!(w.fontes()["pluggy"].dado_ate, Some(20), "o dado bom fica");
    // "Coletar agora" não espera o intervalo.
    w.coletar_tudo(t0 + 180 * 60 + 1, &parar);
    assert_eq!(chamadas.get(), 3);
    // Autorização recusada: nem "Coletar agora" insiste com a mesma credencial.
    w.coletar_tudo(t0 + 180 * 60 + 2, &parar);
    assert_eq!(chamadas.get(), 3);
    let log = std::fs::read_to_string(dados.log()).expect("log");
    assert!(
        log.contains("pluggy transacoes=7 novas=2 faturas=1"),
        "{log}"
    );
    assert!(!log.contains("Banco A"), "o log não leva nome de conta");
}

struct VigiasFalsos {
    respostas: Vec<Result<Option<ResumoDosVigias>, Falha>>,
    chamadas: Rc<Cell<usize>>,
}

impl RodadaDosVigias for VigiasFalsos {
    fn rodar(&mut self) -> Result<Option<ResumoDosVigias>, Falha> {
        self.chamadas.set(self.chamadas.get() + 1);
        self.respostas.remove(0)
    }
}

#[test]
fn os_vigias_rodam_com_novidade_e_de_hora_em_hora_sem_levar_nome_ao_log() {
    let d = tempfile::tempdir().expect("pasta");
    let dados = Dados::novos(&d.path().join("cofre"), &d.path().join("dados"));
    let achou = ResumoDosVigias {
        conciliados: 1,
        vinculados: 0,
        compromissos: vec!["Compromisso Exemplo".into()],
        perguntas: 2,
        falhas: 0,
    };
    let vazia = ResumoDosVigias::default();
    let chamadas = Rc::new(Cell::new(0));
    let pluggy = PluggyFalsa {
        respostas: Rc::new(RefCell::new(vec![Ok(Some(ResumoDaPluggy {
            transacoes: 1,
            novas: 1,
            faturas: 0,
            parcial: false,
            contas: Vec::new(),
        }))])),
        chamadas: Rc::new(Cell::new(0)),
    };
    let config = Config {
        pluggy_minutos: 600,
        ..Config::default()
    };
    let mut w = Worker::novo(dados.clone(), config, None, None)
        .expect("worker")
        .com_pluggy(Box::new(pluggy))
        .com_vigias(Box::new(VigiasFalsos {
            respostas: vec![Ok(Some(achou)), Err(Falha::Banco), Ok(Some(vazia))],
            chamadas: Rc::clone(&chamadas),
        }));
    let t0 = 2_000_000_000;
    let parar = AtomicBool::new(false);
    w.passo(t0, Duration::ZERO, &parar);
    assert_eq!(chamadas.get(), 1);
    w.passo(t0 + 3599, Duration::ZERO, &parar);
    assert_eq!(chamadas.get(), 1);
    // Uma rodada que falha não derruba o laço.
    w.passo(t0 + 3600, Duration::ZERO, &parar);
    w.passo(t0 + 7200, Duration::ZERO, &parar);
    assert_eq!(chamadas.get(), 3);
    let estado = w.estado.vigias.clone().expect("estado dos vigias");
    assert_eq!(estado.quando, t0 + 7200);
    assert_eq!(
        estado.achou_em,
        Some(t0),
        "a rodada vazia não apaga o achado"
    );
    assert_eq!(estado.compromissos, vec!["Compromisso Exemplo".to_owned()]);
    let log = std::fs::read_to_string(dados.log()).expect("log");
    assert!(
        log.contains("vigias conciliados=1 vinculados=0 perguntas=2 falhas=0"),
        "{log}"
    );
    assert!(!log.contains("Compromisso Exemplo"));
}
