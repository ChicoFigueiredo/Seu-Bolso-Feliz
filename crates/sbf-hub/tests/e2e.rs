//! A ponte inteira contra o Gateway falso: plano falso, relógio falso, thread de verdade.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod comum;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use comum::{CLIENT_ID, GatewayFalso, SEGREDO};
use sbf_hub::falso::{PlanoFalso, RelogioFalso, linha_de_teste};
use sbf_hub::plano::{EstadoDaLinha, PlanoDoHub};
use sbf_hub::{Config, Credenciais, EstadoDaPonte, Ponte};
use sbf_livro::Data;
use serde_json::{Value, json};

/// 2026-12-01 12:30 em São Paulo (15:30Z).
const MEIO_DIA: i64 = 1_796_139_000_000;
/// 2026-12-01 07:00 em São Paulo (10:00Z).
const SETE_DA_MANHA: i64 = 1_796_119_200_000;

fn d(t: &str) -> Data {
    Data::de_iso(t).expect("data")
}

fn plano_de_teste() -> PlanoFalso {
    let mut atraso = linha_de_teste("oc2", "Luz", d("2026-11-25"), 12_000);
    atraso.estado = EstadoDaLinha::EmAtraso;
    PlanoFalso::novo(
        d("2026-12-01"),
        d("2026-11-20"),
        d("2026-12-19"),
        vec![
            linha_de_teste("oc1", "Diarista", d("2026-12-04"), 60_000),
            atraso,
            linha_de_teste("oc3", "Internet", d("2026-12-01"), 8_000),
        ],
        vec![],
    )
}

struct Cenario {
    g: GatewayFalso,
    plano: PlanoFalso,
    relogio: RelogioFalso,
    ponte: Ponte,
    parar: Arc<AtomicBool>,
    fio: Option<JoinHandle<()>>,
}

impl Cenario {
    fn novo(hora_ms: i64) -> Self {
        let g = GatewayFalso::iniciar();
        Self {
            g,
            plano: plano_de_teste(),
            relogio: RelogioFalso::em(hora_ms),
            ponte: Ponte::nova(),
            parar: Arc::new(AtomicBool::new(false)),
            fio: None,
        }
    }

    fn config(&self) -> Config {
        Config {
            base: self.g.url.clone(),
            plugin: "br.chico.seu-bolso-feliz".to_owned(),
            espera_ms: 40,
            republicar_ms: 15 * 60_000,
            recuo_inicial_ms: 10,
            recuo_maximo_ms: 80,
        }
    }

    fn ligar(&mut self, segredo: &str) {
        let (ponte, plano, relogio, parar) = (
            self.ponte.clone(),
            self.plano.clone(),
            self.relogio.clone(),
            Arc::clone(&self.parar),
        );
        let (config, cred) = (self.config(), Credenciais::novas(CLIENT_ID, segredo));
        self.fio = Some(std::thread::spawn(move || {
            ponte.rodar(config, cred, Box::new(plano), &relogio, &parar);
        }));
    }

    fn iniciar(hora_ms: i64) -> Self {
        let mut c = Self::novo(hora_ms);
        c.ligar(SEGREDO);
        c
    }

    fn esperar_home(&self) {
        assert!(
            self.g
                .esperar(3000, |e| e.telas.contains_key("falta-pagar")),
            "home não chegou"
        );
    }

    fn paguei(&self, id: &str, oc: &str, valor: i64, data: &str) {
        let rev = self.plano.linha(oc).unwrap().revisao;
        self.g.enfileirar(
            id,
            &format!("ocorrencia-{oc}"),
            "paguei",
            &json!({"ocorrencia": oc, "revisao": rev, "valor": valor, "data": data}),
        );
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

fn texto_do_rodape(tela: &Value) -> String {
    tela["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "rodape")
        .and_then(|c| c["text"].as_str())
        .unwrap()
        .to_owned()
}

#[test]
fn publica_o_icone_a_home_e_os_detalhes() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    assert!(
        c.g.esperar(2000, |e| e.telas.len() == 5),
        "esperava a home, as propostas e 3 detalhes"
    );
    let home = c.g.tela("falta-pagar").unwrap();
    assert!(home["version"].as_i64().unwrap() >= MEIO_DIA);
    assert_eq!(texto_do_rodape(&home), "lida às 12:30");
    for id in ["ocorrencia-oc1", "ocorrencia-oc2", "ocorrencia-oc3"] {
        assert!(c.g.tela(id).is_some(), "{id}");
    }
    assert_eq!(c.g.estado().icones["bolso"]["format"], "svg");
    assert!(c.g.esperar(1000, |_| matches!(
        c.ponte.estado(),
        EstadoDaPonte::Conectada { .. }
    )));
}

#[test]
fn conteudo_igual_nao_republica_e_a_inicial_anda_a_cada_15_minutos() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    assert!(c.g.esperar(2000, |e| e.telas.len() == 5));
    std::thread::sleep(std::time::Duration::from_millis(300));
    let puts = c.g.puts();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(c.g.puts(), puts, "sem mudança, nada é publicado");

    c.relogio.avancar(16 * 60_000);
    assert!(c.g.esperar(3000, |e| e.puts_de_tela.len() == puts + 1));
    let home = c.g.tela("falta-pagar").unwrap();
    assert_eq!(texto_do_rodape(&home), "lida às 12:46");
    assert_eq!(c.g.estado().puts_de_tela.last().unwrap().0, "falta-pagar");
}

#[test]
fn consome_paguei_republica_e_responde() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    let antes = c.g.tela("falta-pagar").unwrap();
    c.relogio.avancar(5_000);
    c.paguei("acao-1", "oc1", 15_000, "2026-12-01");
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-1")));
    assert_eq!(
        c.g.resultado("acao-1").unwrap(),
        json!({"ok": true, "message": "Pagamento de R$ 150,00 registrado"})
    );
    assert_eq!(c.plano.efeitos(), 1);
    let depois = c.g.tela("falta-pagar").unwrap();
    assert!(depois["version"].as_i64() > antes["version"].as_i64());
    // O detalhe já mostra o pagamento e o formulário sugere o que falta.
    let detalhe = c.g.tela("ocorrencia-oc1").unwrap();
    let form = detalhe["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["type"] == "form")
        .unwrap();
    assert_eq!(form["fields"][0]["initial"], 45_000);
    assert!(matches!(
        c.ponte.estado(),
        EstadoDaPonte::Conectada {
            acoes_aplicadas: 1,
            ..
        }
    ));
}

#[test]
fn o_mesmo_id_duas_vezes_e_um_efeito_so() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    c.paguei("acao-dup", "oc1", 15_000, "2026-12-01");
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-dup")));
    // O Gateway entrega de novo o mesmo id (reenvio do aparelho ou queda antes do result).
    let mesma = c.g.estado().entregues["acao-dup"].clone();
    c.g.estado().pendentes.push_back(mesma);
    assert!(c.g.esperar(3000, |e| e.pendentes.is_empty()));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(c.plano.efeitos(), 1);
    assert_eq!(c.plano.linha("oc1").unwrap().pagamentos.len(), 1);
    assert_eq!(c.g.resultado("acao-dup").unwrap()["ok"], true);
}

#[test]
fn ocorrencia_que_mudou_nao_grava_e_a_tela_e_republicada() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    let rev = c.plano.linha("oc1").unwrap().revisao;
    // O banco concilia depois de a Tela ser publicada: a revisão do aparelho envelheceu.
    c.relogio.avancar(1_000);
    c.plano.conciliar("oc1", 60_000);
    c.g.enfileirar(
        "acao-velha",
        "ocorrencia-oc1",
        "paguei",
        &json!({"ocorrencia": "oc1", "revisao": rev, "valor": 100, "data": "2026-12-01"}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-velha")));
    assert_eq!(
        c.g.resultado("acao-velha").unwrap(),
        json!({"ok": false, "message": "A ocorrência mudou; confira e envie de novo"})
    );
    assert_eq!(c.plano.efeitos(), 0);
    let detalhe = c.g.tela("ocorrencia-oc1").unwrap();
    assert!(detalhe.to_string().contains("conciliada"));
}

#[test]
fn nao_paguei_de_conciliada_responde_o_banco_diz_que_pagou() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    c.plano.conciliar("oc1", 60_000);
    c.relogio.avancar(1_000);
    assert!(c.g.esperar(3000, |e| {
        e.telas["ocorrencia-oc1"].to_string().contains("nao-paguei")
    }));
    let rev = c.plano.linha("oc1").unwrap().revisao;
    c.g.enfileirar(
        "acao-np",
        "ocorrencia-oc1",
        "nao-paguei",
        &json!({"ocorrencia": "oc1", "revisao": rev}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-np")));
    assert_eq!(
        c.g.resultado("acao-np").unwrap(),
        json!({"ok": false, "message": "O banco diz que pagou: ficou em Para resolver"})
    );
}

#[test]
fn acao_desconhecida_volta_ok_false() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    c.g.enfileirar("acao-x", "falta-pagar", "apagar-tudo", &json!({}));
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-x")));
    assert_eq!(c.g.resultado("acao-x").unwrap()["ok"], false);
}

#[test]
fn token_vencido_e_renovado_no_meio_do_trabalho() {
    let c = {
        let mut c = Cenario::novo(MEIO_DIA);
        c.g.estado().ttl_s = 1;
        c.ligar(SEGREDO);
        c
    };
    c.esperar_home();
    std::thread::sleep(std::time::Duration::from_millis(1300));
    c.paguei("acao-t", "oc1", 15_000, "2026-12-01");
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-t")));
    assert!(
        c.g.estado().emitidos >= 2,
        "emitidos: {}",
        c.g.estado().emitidos
    );
}

#[test]
fn gateway_reiniciado_com_token_invalido_a_ponte_renova() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    c.g.invalidar_tokens();
    c.paguei("acao-r", "oc1", 15_000, "2026-12-01");
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-r")));
    assert!(c.g.estado().emitidos >= 2);
    assert!(matches!(c.ponte.estado(), EstadoDaPonte::Conectada { .. }));
}

#[test]
fn conflito_409_sobe_a_versao_e_publica() {
    let mut c = Cenario::novo(MEIO_DIA);
    c.g.estado().conflitos_forcados = 1;
    c.ligar(SEGREDO);
    c.esperar_home();
    let v = c.g.tela("falta-pagar").unwrap()["version"]
        .as_i64()
        .unwrap();
    assert!(
        v > MEIO_DIA,
        "a versão tinha de passar a que o Gateway disse ({v})"
    );
    assert!(c.ponte.colher_eventos().contains(&"versao_velha"));
}

#[test]
fn rede_falhando_recua_e_volta_sozinha() {
    let mut c = Cenario::novo(MEIO_DIA);
    c.g.estado().falhas_503 = 3;
    c.ligar(SEGREDO);
    c.esperar_home();
    assert!(c.g.esperar(2000, |_| matches!(
        c.ponte.estado(),
        EstadoDaPonte::Conectada { .. }
    )));
    let eventos = c.ponte.colher_eventos();
    assert!(
        eventos.contains(&"sem_conexao") && eventos.contains(&"reconectada"),
        "{eventos:?}"
    );
}

#[test]
fn sem_acao_o_204_so_chama_de_novo() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(matches!(
        c.ponte.estado(),
        EstadoDaPonte::Conectada {
            acoes_aplicadas: 0,
            ..
        }
    ));
}

#[test]
fn credencial_recusada_vira_desconectada_sem_laco() {
    let mut c = Cenario::novo(MEIO_DIA);
    c.ligar("segredo-errado");
    let f = c.fio.take().unwrap();
    // A thread termina sozinha: não fica tentando.
    let limite = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !f.is_finished() && std::time::Instant::now() < limite {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        f.is_finished(),
        "a ponte devia parar com a credencial recusada"
    );
    f.join().unwrap();
    assert_eq!(
        c.ponte.estado(),
        EstadoDaPonte::Desconectada {
            motivo: "credencial recusada".to_owned()
        }
    );
    assert!(c.g.estado().telas.is_empty());
}

#[test]
fn a_ocorrencia_que_sai_do_ciclo_vira_tela_encerrada() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    assert!(c.g.esperar(2000, |e| e.telas.len() == 5));
    c.relogio.avancar(1_000);
    c.plano.remover("oc3");
    assert!(c.g.esperar(3000, |e| e.telas["ocorrencia-oc3"]["title"]
        == "Fora do ciclo"));
    let t = c.g.tela("ocorrencia-oc3").unwrap().to_string();
    assert!(!t.contains("\"form\"") && !t.contains("\"action\""));
}

#[test]
fn resumo_das_8h_so_depois_das_8h_e_resolve_quando_nada_resta() {
    // 07:00: nada. Depois das 8h: publica uma vez. Tudo pago: resolve.
    let c = Cenario::iniciar(SETE_DA_MANHA);
    c.esperar_home();
    std::thread::sleep(std::time::Duration::from_millis(250));
    assert!(c.g.estado().alertas.is_empty());

    c.relogio.definir(MEIO_DIA);
    assert!(c.g.esperar(3000, |e| e.alertas.len() == 1));
    let ev = c.g.estado().alertas[0].evento.clone();
    assert_eq!(ev["eventId"], "resumo:2026-12-01");
    assert_eq!(ev["severity"], "important");
    assert_eq!(ev["message"], "1 vence hoje · R$ 80,00; 1 em atraso");

    c.paguei("p-luz", "oc2", 12_000, "2026-12-01");
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("p-luz")));
    c.paguei("p-net", "oc3", 8_000, "2026-12-01");
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("p-net")));
    assert!(
        c.g.esperar(3000, |e| e.alertas[0].resolvido),
        "o resumo devia ser resolvido"
    );
    assert_eq!(c.g.estado().alertas.len(), 1);
}

#[test]
fn nenhum_json_publicado_leva_dado_sensivel() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    c.paguei("acao-p", "oc1", 15_000, "2026-12-01");
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-p")));
    assert!(c.g.esperar(3000, |e| !e.alertas.is_empty()));
    let sensiveis = [
        r"\d{3}\.\d{3}\.\d{3}-\d{2}",
        r"\d{2}\.\d{3}\.\d{3}/\d{4}-\d{2}",
        r"\b\d{11}\b",
        r"\b\d{14}\b",
        r"E\d{8}\d{12}[A-Za-z0-9]{11}",
        r"(?i)ag[êe]ncia|conta corrente|chave pix",
    ];
    let e = c.g.estado();
    let tudo: Vec<String> = e
        .telas
        .values()
        .map(Value::to_string)
        .chain(e.alertas.iter().map(|a| a.evento.to_string()))
        .chain(e.resultados.values().map(Value::to_string))
        .collect();
    assert!(tudo.len() >= 5);
    for texto in &tudo {
        for padrao in sensiveis {
            assert!(
                !regex::Regex::new(padrao).unwrap().is_match(texto),
                "{padrao} em {texto}"
            );
        }
    }
}

#[test]
fn plano_indisponivel_nao_derruba_a_ponte() {
    let mut c = Cenario::novo(MEIO_DIA);
    c.plano.definir_indisponivel(true);
    c.ligar(SEGREDO);
    assert!(c.g.esperar(3000, |_| {
        c.ponte.colher_eventos().contains(&"plano_indisponivel")
    }));
    assert!(c.g.estado().telas.is_empty());
    c.plano.definir_indisponivel(false);
    c.esperar_home();
}

// O trait é objeto-seguro e Send: o adaptador real entra assim.
#[allow(dead_code)]
fn _o_plano_e_send(p: Box<dyn PlanoDoHub>) -> Box<dyn PlanoDoHub + Send> {
    p
}
