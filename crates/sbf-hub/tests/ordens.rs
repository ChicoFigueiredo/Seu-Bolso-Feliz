//! As ordens à Rita pela ponte inteira (spec 18, F2): o campo de ordem responde na hora, a Rita
//! atende numa thread própria, as Telas saem logo depois, e aprovar, descartar, escolher e
//! desfazer andam pelo id da ação. Gateway falso, plano falso, processador falso.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod comum;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use comum::{CLIENT_ID, GatewayFalso, SEGREDO};
use sbf_hub::falso::{PlanoFalso, RelogioFalso, linha_de_teste};
use sbf_hub::plano::{
    AplicadaDoHub, OpcaoDoHub, OrdemRecenteDoHub, PerguntaDoHub, PropostaDoHub, RascunhoDoHub,
    SituacaoDaOrdem,
};
use sbf_hub::{Atendimento, Config, Credenciais, Ponte, ProcessadorDeOrdens};
use sbf_livro::Data;
use serde_json::{Value, json};

/// 2026-12-01 12:30 em São Paulo (15:30Z).
const MEIO_DIA: i64 = 1_796_139_000_000;

fn d(t: &str) -> Data {
    Data::de_iso(t).expect("data")
}

/// O que o processador falso faz com a próxima ordem.
#[derive(Clone, Copy)]
enum Roteiro {
    /// A Rita aplicou um pagamento e propôs o centro.
    ComProposta,
    /// A Rita procurou para trás: três conciliações exatas (uma já desatualizada) e um rascunho.
    ComExatas,
    /// A Rita perguntou qual das duas.
    ComPergunta,
    /// Não há provedor configurado.
    SemProvedor,
}

/// Atende as ordens que o campo de busca pôs no plano falso, uma por vez, devagar.
struct ProcessadorFalso {
    plano: PlanoFalso,
    roteiro: Roteiro,
    demora_ms: u64,
    feitas: usize,
    simultaneas: Arc<AtomicUsize>,
    maximo_simultaneo: Arc<AtomicUsize>,
    textos: Arc<Mutex<Vec<String>>>,
}

impl ProcessadorDeOrdens for ProcessadorFalso {
    fn atender_proxima(&mut self) -> Atendimento {
        let ordens = self.plano.ordens();
        let Some(ordem) = ordens.get(self.feitas) else {
            return Atendimento::SemOrdem;
        };
        let agora = self.simultaneas.fetch_add(1, Ordering::SeqCst) + 1;
        self.maximo_simultaneo.fetch_max(agora, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(self.demora_ms));
        self.textos.lock().unwrap().push(ordem.texto.clone());
        let mut painel = self.plano.painel();
        let (situacao, mensagem) = match self.roteiro {
            Roteiro::ComProposta => {
                painel.propostas.push(PropostaDoHub {
                    id: format!("prop_{}", self.feitas),
                    descricao: "Mudar o centro de DigitalOcean para LG".to_owned(),
                    sugeridos: vec!["centro".to_owned()],
                    precisa_revisar: false,
                    ordem: Some(ordem.texto.clone()),
                    exatas_da_ordem: None,
                    estado_atual: None,
                });
                painel.aplicadas.push(AplicadaDoHub {
                    alteracao: format!("alt_{}", self.feitas),
                    descricao: "Pagamento informado em DigitalOcean: R$ 120,00".to_owned(),
                });
                (
                    SituacaoDaOrdem::Respondida,
                    "Apliquei o pagamento; falta aprovar o centro".to_owned(),
                )
            }
            Roteiro::ComExatas => {
                for i in 0..3 {
                    painel.propostas.push(PropostaDoHub {
                        id: format!("exata_{i}"),
                        descricao: format!("Conciliar o Pix {i} com Diarista"),
                        sugeridos: vec![],
                        precisa_revisar: i == 2,
                        ordem: Some(ordem.texto.clone()),
                        exatas_da_ordem: Some(format!("busca:{}", ordem.acao_id)),
                        estado_atual: None,
                    });
                }
                painel.rascunhos.push(RascunhoDoHub {
                    ordem: ordem.texto.clone(),
                });
                (
                    SituacaoDaOrdem::Respondida,
                    "Achei três Pix para trás".to_owned(),
                )
            }
            Roteiro::ComPergunta => {
                painel.perguntas.push(PerguntaDoHub {
                    id: format!("busca:{}-p1", ordem.acao_id),
                    texto: "Qual das duas DigitalOcean?".to_owned(),
                    ordem: ordem.texto.clone(),
                    opcoes: vec![
                        OpcaoDoHub {
                            id: "rec_a:2026-12".to_owned(),
                            rotulo: "05/12 · R$ 120,00".to_owned(),
                        },
                        OpcaoDoHub {
                            id: "rec_b:2026-12".to_owned(),
                            rotulo: "10/12 · R$ 80,00".to_owned(),
                        },
                    ],
                });
                (
                    SituacaoDaOrdem::Respondida,
                    "Preciso que você escolha".to_owned(),
                )
            }
            Roteiro::SemProvedor => (
                SituacaoDaOrdem::Falhou,
                "a Rita não está configurada (sbf rita ordens chave anthropic|openrouter)"
                    .to_owned(),
            ),
        };
        painel.ordens.insert(
            0,
            OrdemRecenteDoHub {
                texto: ordem.texto.clone(),
                situacao,
                mensagem,
            },
        );
        self.plano.definir_painel(painel);
        self.feitas += 1;
        self.simultaneas.fetch_sub(1, Ordering::SeqCst);
        if situacao == SituacaoDaOrdem::Falhou {
            Atendimento::NaoAtendida
        } else {
            Atendimento::Atendida
        }
    }
}

struct Cenario {
    g: GatewayFalso,
    plano: PlanoFalso,
    relogio: RelogioFalso,
    ponte: Ponte,
    parar: Arc<AtomicBool>,
    fio: Option<JoinHandle<()>>,
    maximo_simultaneo: Arc<AtomicUsize>,
    textos: Arc<Mutex<Vec<String>>>,
}

impl Cenario {
    fn iniciar(roteiro: Roteiro, demora_ms: u64) -> Self {
        let g = GatewayFalso::iniciar();
        let plano = PlanoFalso::novo(
            d("2026-12-01"),
            d("2026-11-20"),
            d("2026-12-19"),
            vec![linha_de_teste(
                "oc1",
                "DigitalOcean",
                d("2026-12-05"),
                12_000,
            )],
            vec![],
        );
        let relogio = RelogioFalso::em(MEIO_DIA);
        let ponte = Ponte::nova();
        let parar = Arc::new(AtomicBool::new(false));
        let maximo_simultaneo = Arc::new(AtomicUsize::new(0));
        let textos = Arc::new(Mutex::new(Vec::new()));
        let processador = ProcessadorFalso {
            plano: plano.clone(),
            roteiro,
            demora_ms,
            feitas: 0,
            simultaneas: Arc::new(AtomicUsize::new(0)),
            maximo_simultaneo: Arc::clone(&maximo_simultaneo),
            textos: Arc::clone(&textos),
        };
        let config = Config {
            base: g.url.clone(),
            plugin: "br.chico.seu-bolso-feliz".to_owned(),
            // Longo de propósito: só a espera curta das ordens faz as Telas saírem a tempo.
            espera_ms: 10_000,
            republicar_ms: 15 * 60_000,
            recuo_inicial_ms: 10,
            recuo_maximo_ms: 80,
        };
        let (p, pl, rita, r, pa) = (
            ponte.clone(),
            plano.clone(),
            plano.clone(),
            relogio.clone(),
            Arc::clone(&parar),
        );
        let fio = std::thread::spawn(move || {
            p.rodar_completa(
                config,
                Credenciais::novas(CLIENT_ID, SEGREDO),
                Box::new(pl),
                Some(Box::new(rita)),
                None,
                Some(Box::new(processador)),
                &r,
                &pa,
            );
        });
        let c = Self {
            g,
            plano,
            relogio,
            ponte,
            parar,
            fio: Some(fio),
            maximo_simultaneo,
            textos,
        };
        assert!(
            c.g.esperar(3000, |e| e.telas.contains_key("falta-pagar")),
            "a inicial não chegou"
        );
        c
    }

    fn ordem(&self, id: &str, texto: &str) {
        self.g.enfileirar_criada_em(
            id,
            "falta-pagar",
            "ordem",
            &json!({"query": texto}),
            // 2026-12-02T01:30Z: 01/12 22:30 em São Paulo.
            "2026-12-02T01:30:00.000Z",
        );
    }

    fn agir(&self, id: &str, acao: &str, params: &Value) {
        self.g.enfileirar(id, "propostas", acao, params);
    }

    fn resultado(&self, id: &str) -> Value {
        assert!(
            self.g.esperar(5000, |e| e.resultados.contains_key(id)),
            "sem resultado para {id}"
        );
        self.g.resultado(id).unwrap()
    }

    fn tela_tem(&self, tela: &str, trecho: &str) -> bool {
        let trecho = trecho.to_owned();
        let tela = tela.to_owned();
        self.g.esperar(6000, move |e| {
            e.telas
                .get(&tela)
                .is_some_and(|t| t.to_string().contains(&trecho))
        })
    }
}

impl Drop for Cenario {
    fn drop(&mut self) {
        self.parar.store(true, Ordering::SeqCst);
        if let Some(f) = self.fio.take() {
            let _ = f.join();
        }
    }
}

const RECEBIDA: &str = "Recebida. A resposta da Rita aparece em Propostas.";

#[test]
fn a_ordem_responde_na_hora_mesmo_com_a_rita_devagar_e_as_telas_saem_depois() {
    let c = Cenario::iniciar(Roteiro::ComProposta, 1_200);
    let t0 = Instant::now();
    c.ordem("acao-1", "Paguei a DigitalOcean, coloca no centro LG");
    let r = c.resultado("acao-1");
    assert_eq!(r, json!({"ok": true, "message": RECEBIDA}));
    assert!(
        t0.elapsed() < Duration::from_millis(900),
        "a resposta não espera a Rita: {:?}",
        t0.elapsed()
    );
    assert!(
        c.plano.painel().propostas.is_empty(),
        "a Rita ainda trabalha"
    );
    // Quando a Rita termina, as Telas saem (sem esperar o long-poll de 10 s).
    assert!(c.tela_tem("propostas", "Mudar o centro de DigitalOcean para LG"));
    assert!(c.tela_tem("falta-pagar", "1 proposta e 0 perguntas da Rita"));
    assert_eq!(
        c.textos.lock().unwrap().as_slice(),
        ["Paguei a DigitalOcean, coloca no centro LG"]
    );
    // O dia da ordem é o do envio em São Paulo, não o do processamento.
    assert_eq!(c.plano.ordens()[0].dia_do_envio, d("2026-12-01"));
}

#[test]
fn as_ordens_sao_atendidas_uma_por_vez() {
    let c = Cenario::iniciar(Roteiro::ComProposta, 300);
    c.ordem("acao-1", "ordem um");
    c.ordem("acao-2", "ordem dois");
    c.ordem("acao-3", "ordem tres");
    assert!(c.g.esperar(8000, |e| e.resultados.len() == 3));
    assert!(c.g.esperar(8000, |_| c.textos.lock().unwrap().len() == 3));
    assert_eq!(c.maximo_simultaneo.load(Ordering::SeqCst), 1);
    assert_eq!(
        c.textos.lock().unwrap().as_slice(),
        ["ordem um", "ordem dois", "ordem tres"]
    );
}

#[test]
fn aprovar_aplica_e_o_mesmo_id_duas_vezes_e_um_efeito_so() {
    let c = Cenario::iniciar(Roteiro::ComProposta, 50);
    c.ordem("acao-1", "Paguei a DigitalOcean");
    assert!(c.tela_tem("propostas", "Aprovar"));
    c.agir("ap-1", "aprovar", &json!({"proposta": "prop_0"}));
    let r = c.resultado("ap-1");
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(c.plano.efeitos_da_rita(), 1);
    // O Gateway entrega o mesmo id outra vez: nada se repete.
    let mesma = c.g.estado().entregues["ap-1"].clone();
    c.g.estado().pendentes.push_back(mesma);
    assert!(c.g.esperar(3000, |e| e.pendentes.is_empty()));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(c.plano.efeitos_da_rita(), 1);
    // A proposta saiu da Tela.
    assert!(c.g.esperar(4000, |e| {
        !e.telas["propostas"].to_string().contains("prop_0")
    }));
}

#[test]
fn proposta_com_a_ocorrencia_mudada_responde_ok_false_e_a_tela_pede_revisao() {
    let c = Cenario::iniciar(Roteiro::ComProposta, 50);
    c.ordem("acao-1", "Paguei a DigitalOcean");
    assert!(c.tela_tem("propostas", "Aprovar"));
    // A ocorrência mudou depois de a proposta nascer.
    let mut painel = c.plano.painel();
    painel.propostas[0].precisa_revisar = true;
    c.plano.definir_painel(painel);
    c.agir("ap-1", "aprovar", &json!({"proposta": "prop_0"}));
    let r = c.resultado("ap-1");
    assert_eq!(
        r,
        json!({"ok": false, "message": "A ocorrência mudou; a proposta precisa de nova revisão"})
    );
    assert_eq!(c.plano.efeitos_da_rita(), 0);
    c.relogio.avancar(1_000);
    assert!(c.tela_tem("propostas", "precisa revisar"));
    let tela = c.g.tela("propostas").unwrap().to_string();
    assert!(
        !tela.contains("\"actionId\":\"aprovar\""),
        "sem Aprovar: {tela}"
    );
    assert!(tela.contains("\"actionId\":\"descartar\""));
}

#[test]
fn descartar_encerra_e_desfazer_da_rita_tira_a_alteracao() {
    let c = Cenario::iniciar(Roteiro::ComProposta, 50);
    c.ordem("acao-1", "Paguei a DigitalOcean");
    assert!(c.tela_tem("propostas", "Desfazer"));
    c.agir("ds-1", "descartar", &json!({"proposta": "prop_0"}));
    assert_eq!(c.resultado("ds-1")["ok"], true);
    c.agir("dr-1", "desfazer-rita", &json!({"alteracao": "alt_0"}));
    assert_eq!(c.resultado("dr-1")["ok"], true);
    assert_eq!(c.plano.efeitos_da_rita(), 2);
    assert!(c.g.esperar(4000, |e| {
        let t = e.telas["propostas"].to_string();
        !t.contains("prop_0") && !t.contains("alt_0")
    }));
}

#[test]
fn pergunta_escolher_vira_nova_ordem_e_so_uma_escolha_vale() {
    let c = Cenario::iniciar(Roteiro::ComPergunta, 50);
    c.ordem("acao-1", "Paguei a DigitalOcean");
    assert!(c.tela_tem("propostas", "Qual das duas DigitalOcean?"));
    assert!(c.tela_tem("falta-pagar", "1 pergunta"));
    c.agir(
        "es-1",
        "escolher",
        &json!({"pergunta": "busca:acao-1-p1", "opcao": "rec_a:2026-12"}),
    );
    assert_eq!(
        c.resultado("es-1"),
        json!({"ok": true, "message": RECEBIDA})
    );
    assert_eq!(c.plano.escolhas().len(), 1);
    assert_eq!(c.plano.escolhas()[0].opcao, "rec_a:2026-12");
    c.agir(
        "es-2",
        "escolher",
        &json!({"pergunta": "busca:acao-1-p1", "opcao": "rec_b:2026-12"}),
    );
    assert_eq!(c.resultado("es-2")["ok"], false);
    assert_eq!(c.plano.escolhas().len(), 1);
}

#[test]
fn sem_provedor_a_ordem_falha_e_a_tela_diz_o_que_fazer() {
    let c = Cenario::iniciar(Roteiro::SemProvedor, 50);
    c.ordem("acao-1", "Paguei a luz");
    assert_eq!(
        c.resultado("acao-1"),
        json!({"ok": true, "message": RECEBIDA})
    );
    assert!(c.tela_tem("propostas", "a Rita não está configurada"));
    assert!(c.tela_tem("propostas", "sbf rita ordens chave"));
    assert!(c.tela_tem("falta-pagar", "Alguma ordem não foi atendida"));
}

#[test]
fn o_log_da_ponte_so_tem_rotulos_fixos_das_ordens() {
    let c = Cenario::iniciar(Roteiro::ComProposta, 50);
    c.ordem("acao-1", "Paguei a DigitalOcean CPF 123.456.789-09");
    assert!(c.tela_tem("propostas", "Aprovar"));
    let eventos = c.ponte.colher_eventos();
    assert!(eventos.contains(&"ordem_atendida"), "{eventos:?}");
    for e in eventos {
        assert!(!e.contains("123") && !e.contains("DigitalOcean"), "{e}");
    }
}

#[test]
fn as_exatas_do_para_tras_se_aprovam_juntas_uma_vez_so_e_a_desatualizada_fica() {
    let c = Cenario::iniciar(Roteiro::ComExatas, 50);
    c.ordem("acao-1", "procura para trás os outros Pix da Diarista");
    assert!(c.tela_tem("propostas", "Aprovar as 2 exatas"));
    let tela = c.g.tela("propostas").unwrap().to_string();
    assert!(tela.contains("Rascunho de padrão criado; ative na janela"));
    // O botão das exatas leva o id do conjunto (o da ordem).
    c.agir("lt-1", "aprovar-exatas", &json!({"ordem": "busca:acao-1"}));
    let r = c.resultado("lt-1");
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(c.plano.efeitos_da_rita(), 2);
    assert!(
        r["message"].as_str().unwrap().contains("1 precisa"),
        "diz quantas ficaram: {r}"
    );
    // O Gateway entrega o mesmo id outra vez: nada se repete.
    let mesma = c.g.estado().entregues["lt-1"].clone();
    c.g.estado().pendentes.push_back(mesma);
    assert!(c.g.esperar(3000, |e| e.pendentes.is_empty()));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(c.plano.efeitos_da_rita(), 2);
    // Só a desatualizada segue na Tela, marcada, sem botão de aprovar.
    assert!(c.g.esperar(4000, |e| {
        let t = e.telas["propostas"].to_string();
        t.contains("exata_2") && !t.contains("exata_0") && !t.contains("aprovar-exatas")
    }));
    // Um conjunto desconhecido não aprova nada.
    c.agir("lt-2", "aprovar-exatas", &json!({"ordem": "busca:outra"}));
    assert_eq!(c.resultado("lt-2")["ok"], false);
    c.agir("lt-3", "aprovar-exatas", &json!({}));
    assert_eq!(c.resultado("lt-3")["ok"], false);
}
