//! Sem vigias (nenhuma pergunta, nenhuma luz) as Telas são byte a byte as de antes dos vigias
//! (spec 19 §7). O arquivo em `tests/dados/` foi gerado pelo código anterior a eles.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use sbf_hub::falso::{PlanoFalso, linha_de_teste, pausada_de_teste};
use sbf_hub::plano::{EstadoDaLinha, PainelDaRita};
use sbf_hub::telas::{Carimbo, telas_da_janela};
use sbf_livro::Data;

fn d(t: &str) -> Data {
    Data::de_iso(t).expect("data")
}

#[test]
fn sem_vigias_as_telas_sao_as_de_sempre() {
    let mut atraso = linha_de_teste("oc2", "Luz", d("2026-11-25"), 12_000);
    atraso.estado = EstadoDaLinha::EmAtraso;
    let plano = PlanoFalso::novo(
        d("2026-12-01"),
        vec![
            linha_de_teste("oc1", "Diarista", d("2026-12-04"), 60_000),
            atraso,
            linha_de_teste("oc3", "Internet", d("2026-12-01"), 8_000),
            pausada_de_teste(
                "oc4",
                "Academia",
                d("2026-12-10"),
                9_000,
                "12/2026",
                "viagem",
            ),
        ],
    );
    let telas = telas_da_janela(
        &plano,
        &PainelDaRita::default(),
        d("2026-12-01"),
        Carimbo {
            versao: 1,
            agora_ms: 1_796_139_000_000,
        },
    )
    .expect("telas");
    let texto: String = telas.iter().map(|(id, t)| format!("{id} {t}\n")).collect();
    let caminho =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dados/sem_vigias.txt");
    if std::env::var_os("SBF_GRAVAR_REFERENCIA").is_some() {
        std::fs::write(&caminho, &texto).expect("gravar");
    }
    let esperado = std::fs::read_to_string(&caminho).expect("referência");
    assert_eq!(texto, esperado);
}
