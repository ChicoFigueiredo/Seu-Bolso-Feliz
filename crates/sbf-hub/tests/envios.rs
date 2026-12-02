//! O consumo dos envios do celular (spec 18, F3) contra o Gateway falso: long-poll de
//! `shares/next`, download, conferência de tamanho e `sha256`, o recebedor grava e SÓ ENTÃO o
//! `ack`. Dados fictícios.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod comum;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use comum::{CLIENT_ID, GatewayFalso, SEGREDO};
use sbf_hub::falso::{PlanoFalso, RecebedorFalso, RelogioFalso, linha_de_teste};
use sbf_hub::{Config, Credenciais, Ponte};
use sbf_livro::Data;
use serde_json::json;

/// 2026-12-01 12:30 em São Paulo (15:30Z).
const MEIO_DIA: i64 = 1_796_139_000_000;

fn d(t: &str) -> Data {
    Data::de_iso(t).expect("data")
}

struct Cenario {
    g: GatewayFalso,
    recebedor: RecebedorFalso,
    ponte: Ponte,
    plano: PlanoFalso,
    parar: Arc<AtomicBool>,
    fio: Option<JoinHandle<()>>,
}

impl Cenario {
    fn novo() -> Self {
        Self {
            g: GatewayFalso::iniciar(),
            recebedor: RecebedorFalso::novo(),
            ponte: Ponte::nova(),
            plano: PlanoFalso::novo(
                d("2026-12-01"),
                vec![linha_de_teste("oc1", "Diarista", d("2026-12-04"), 60_000)],
            ),
            parar: Arc::new(AtomicBool::new(false)),
            fio: None,
        }
    }

    fn ligar(&mut self, com_recebedor: bool) {
        let (ponte, plano, parar) = (
            self.ponte.clone(),
            self.plano.clone(),
            Arc::clone(&self.parar),
        );
        let config = Config {
            base: self.g.url.clone(),
            plugin: "br.chico.seu-bolso-feliz".to_owned(),
            espera_ms: 40,
            republicar_ms: 15 * 60_000,
            recuo_inicial_ms: 10,
            recuo_maximo_ms: 80,
            arquivo_dos_ciclos: None,
        };
        let recebedor: Option<Box<dyn sbf_hub::RecebedorDeEnvios>> =
            com_recebedor.then(|| Box::new(self.recebedor.clone()) as _);
        let relogio = RelogioFalso::em(MEIO_DIA);
        self.fio = Some(std::thread::spawn(move || {
            ponte.rodar_com_envios(
                config,
                Credenciais::novas(CLIENT_ID, SEGREDO),
                Box::new(plano),
                recebedor,
                &relogio,
                &parar,
            );
        }));
    }

    fn iniciar() -> Self {
        let mut c = Self::novo();
        c.ligar(true);
        c
    }

    fn confirmado(&self, id: &str) -> bool {
        self.g.esperar(3000, |e| {
            e.acks.get(id).is_some_and(|a| a["outcome"] == "confirmed")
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

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimagem ficticia do comprovante";

#[test]
fn guarda_o_arquivo_e_so_entao_confirma() {
    let c = Cenario::iniciar();
    c.g.enfileirar_envio(
        "envio0000000000001",
        "comprovante.png",
        "image/png",
        PNG,
        &json!({"ocrText": "Pix enviado R$ 600,00", "note": "paguei a diarista Fulana",
                "sharedAt": "2026-12-02T01:30:00Z", "capturedAt": "2026-12-01T22:20:00-03:00"}),
    );
    assert!(c.confirmado("envio0000000000001"), "sem ack confirmed");
    let g = c.recebedor.guardados();
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].nome, "comprovante.png");
    assert_eq!(g[0].mime, "image/png");
    assert_eq!(g[0].bytes, PNG);
    assert_eq!(g[0].texto_do_ocr.as_deref(), Some("Pix enviado R$ 600,00"));
    assert_eq!(g[0].nota.as_deref(), Some("paguei a diarista Fulana"));
    // 2026-12-02T01:30Z é 22:30 de 01/12 em São Paulo.
    assert_eq!(g[0].dia_do_envio, d("2026-12-01"));
    // 2026-12-01T22:20-03:00 = 2026-12-02T01:20:00Z.
    assert_eq!(g[0].capturado_em, Some(1_796_174_400));
    assert_eq!(c.g.downloads_de("envio0000000000001"), 1);
    // O que o worker.log recebe: só o tamanho e o tipo.
    let registrados = c.ponte.colher_envios();
    assert_eq!(registrados.len(), 1);
    assert_eq!(registrados[0].tamanho, PNG.len());
    assert_eq!(registrados[0].mime, "image/png");
}

#[test]
fn a_nota_e_o_ocr_vazios_viram_nada() {
    let c = Cenario::iniciar();
    c.g.enfileirar_envio(
        "envio0000000000001",
        "",
        "application/pdf",
        b"%PDF-1.4 ficticio",
        &json!({"ocrText": "  \n", "note": "   "}),
    );
    assert!(c.confirmado("envio0000000000001"));
    let g = &c.recebedor.guardados()[0];
    assert_eq!(g.texto_do_ocr, None);
    assert_eq!(g.nota, None);
    // Sem nome que preste, o arquivo ganha um com a extensão do tipo.
    assert_eq!(g.nome, "comprovante.pdf");
    // Sem sharedAt nem capturedAt: o dia é o de "agora" (o relógio injetado).
    assert_eq!(g.dia_do_envio, d("2026-12-01"));
    assert_eq!(g.capturado_em, None);
}

#[test]
fn a_queda_antes_do_ack_reentrega_e_nao_duplica() {
    let c = Cenario::novo();
    // O ack falha (503): o envio volta, o recebedor o vê de novo e o ack passa na segunda.
    c.g.estado().falhas_503_no_ack = 1;
    let mut c = c;
    c.ligar(true);
    c.g.enfileirar_envio("envio0000000000001", "a.png", "image/png", PNG, &json!({}));
    assert!(c.confirmado("envio0000000000001"));
    assert_eq!(
        c.g.entregas("envio0000000000001"),
        2,
        "o Gateway reentregou"
    );
    assert_eq!(c.recebedor.guardados().len(), 1, "um documento só");
    assert!(c.recebedor.chamadas() >= 2);
}

#[test]
fn falha_transitoria_do_recebedor_nao_confirma_e_a_proxima_entrega_passa() {
    let c = Cenario::novo();
    c.recebedor.falhar_transitoriamente(2);
    let mut c = c;
    c.ligar(true);
    c.g.enfileirar_envio("envio0000000000001", "a.png", "image/png", PNG, &json!({}));
    assert!(c.confirmado("envio0000000000001"));
    assert_eq!(c.g.entregas("envio0000000000001"), 3);
    assert_eq!(c.recebedor.guardados().len(), 1);
}

#[test]
fn recusa_permanente_do_recebedor_rejeita_com_o_motivo() {
    let c = Cenario::novo();
    c.recebedor.recusar_com("o cofre está cheio");
    let mut c = c;
    c.ligar(true);
    c.g.enfileirar_envio("envio0000000000001", "a.png", "image/png", PNG, &json!({}));
    assert!(c.g.esperar(3000, |e| e.acks.contains_key("envio0000000000001")));
    let ack = c.g.ack("envio0000000000001").unwrap();
    assert_eq!(ack["outcome"], "rejected");
    assert_eq!(ack["message"], "o cofre está cheio");
}

#[test]
fn arquivo_diferente_do_enviado_nao_confirma_e_na_terceira_rejeita() {
    let c = Cenario::novo();
    c.g.estado().corromper_downloads = 3;
    let mut c = c;
    c.ligar(true);
    c.g.enfileirar_envio("envio0000000000001", "a.png", "image/png", PNG, &json!({}));
    assert!(c.g.esperar(5000, |e| e.acks.contains_key("envio0000000000001")));
    let ack = c.g.ack("envio0000000000001").unwrap();
    assert_eq!(ack["outcome"], "rejected");
    assert_eq!(ack["message"], "o arquivo chegou diferente do enviado");
    assert_eq!(c.g.entregas("envio0000000000001"), 3, "tentou 3 vezes");
    assert_eq!(c.recebedor.chamadas(), 0, "nada divergente chega ao cofre");
    assert!(c.recebedor.guardados().is_empty());
}

#[test]
fn arquivo_que_chega_certo_na_segunda_vez_e_confirmado() {
    let c = Cenario::novo();
    c.g.estado().corromper_downloads = 1;
    let mut c = c;
    c.ligar(true);
    c.g.enfileirar_envio("envio0000000000001", "a.png", "image/png", PNG, &json!({}));
    assert!(c.confirmado("envio0000000000001"));
    assert_eq!(c.g.downloads_de("envio0000000000001"), 2);
    assert_eq!(c.recebedor.guardados().len(), 1);
}

#[test]
fn download_com_servidor_fora_nao_confirma_nem_rejeita() {
    let c = Cenario::novo();
    c.g.estado().falhas_503_no_download = 2;
    let mut c = c;
    c.ligar(true);
    c.g.enfileirar_envio("envio0000000000001", "a.png", "image/png", PNG, &json!({}));
    // 503 não conta como arquivo diferente: passa de 3 entregas sem rejeitar.
    assert!(c.confirmado("envio0000000000001"));
    assert_eq!(c.g.entregas("envio0000000000001"), 3);
}

#[test]
fn link_e_tipo_fora_da_lista_sao_rejeitados_com_motivo_curto() {
    let c = Cenario::iniciar();
    c.g.enfileirar_envio_de_link("envio0000000000001", "https://exemplo.test/x");
    c.g.enfileirar_envio(
        "envio0000000000002",
        "a.gif",
        "image/gif",
        b"GIF89a",
        &json!({}),
    );
    assert!(c.g.esperar(3000, |e| e.acks.len() == 2));
    for id in ["envio0000000000001", "envio0000000000002"] {
        let ack = c.g.ack(id).unwrap();
        assert_eq!(ack["outcome"], "rejected", "{id}");
        let m = ack["message"].as_str().unwrap();
        assert!(
            m.chars().count() <= 200 && m.contains("imagem e PDF"),
            "{m}"
        );
    }
    assert_eq!(c.recebedor.chamadas(), 0);
    assert_eq!(
        c.g.downloads_de("envio0000000000001"),
        0,
        "link não tem arquivo"
    );
}

#[test]
fn sem_o_escopo_as_acoes_seguem_e_os_envios_esperam() {
    let c = Cenario::novo();
    c.g.estado().sem_escopo_de_envios = true;
    let mut c = c;
    c.ligar(true);
    assert!(c.g.esperar(3000, |e| e.telas.contains_key("ciclo-2026-11")));
    assert!(
        c.g.esperar(3000, |_| {
            c.ponte.colher_eventos().contains(&"envios_nao_autorizado")
        }),
        "o aviso sai uma vez"
    );
    // A ponte principal não caiu por causa disso.
    assert!(matches!(
        c.ponte.estado(),
        sbf_hub::EstadoDaPonte::Conectada { .. }
    ));
}

#[test]
fn sem_recebedor_nenhum_envio_e_consumido() {
    let mut c = Cenario::novo();
    c.ligar(false);
    c.g.enfileirar_envio("envio0000000000001", "a.png", "image/png", PNG, &json!({}));
    assert!(c.g.esperar(3000, |e| e.telas.contains_key("ciclo-2026-11")));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(c.g.entregas("envio0000000000001"), 0);
}

#[test]
fn acoes_e_envios_andam_juntos_sem_um_esperar_o_outro() {
    let c = Cenario::iniciar();
    assert!(c.g.esperar(3000, |e| e.telas.contains_key("ciclo-2026-11")));
    c.g.enfileirar_envio("envio0000000000001", "a.png", "image/png", PNG, &json!({}));
    let rev = c.plano.linha("oc1").unwrap().revisao;
    c.g.enfileirar(
        "acao1",
        &sbf_hub::telas::id_da_tela_da_linha(&c.plano.linha("oc1").unwrap()),
        "paguei",
        &json!({"ocorrencia": "oc1", "revisao": rev, "valor": 60_000, "data": "2026-12-01"}),
    );
    assert!(c.confirmado("envio0000000000001"));
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao1")));
    assert_eq!(c.plano.efeitos(), 1);
}

#[test]
fn nada_do_conteudo_vai_ao_log_nem_ao_debug() {
    let c = Cenario::iniciar();
    c.g.enfileirar_envio(
        "envio0000000000001",
        "comprovante-secreto.png",
        "image/png",
        PNG,
        &json!({"ocrText": "CPF 000.000.000-00 Pix", "note": "nota-secreta-do-usuario"}),
    );
    assert!(c.confirmado("envio0000000000001"));
    let eventos = c.ponte.colher_eventos();
    let envios = c.ponte.colher_envios();
    let tudo = format!("{eventos:?} {envios:?}");
    for proibido in ["secret", "CPF", "000.000", "Pix", "comprovante-"] {
        assert!(!tudo.contains(proibido), "vazou {proibido}: {tudo}");
    }
}
